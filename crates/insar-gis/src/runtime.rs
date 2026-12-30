use super::{NativeGisError, NativeGisErrorCode};
use libloading::Library;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::CString;
use std::fs;
use std::os::raw::{c_char, c_int, c_void};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;

pub const SUPPORTED_GIS_DRIVERS: &[&str] = &["GTiff", "ENVI"];
/// Full driver capability set verified during runtime probing of self-contained
/// macOS bundles (manifest `drivers` stays bounded to `GTiff`/`ENVI` for
/// cross-platform manifest compatibility).
pub const REQUIRED_EXTENDED_GIS_DRIVERS: &[&str] = &[
    "GTiff",
    "COG",
    "ENVI",
    "VRT",
    "MEM",
    "JP2OpenJPEG",
    "HFA",
    "PNG",
    "JPEG",
    "GeoJSON",
    "ESRI Shapefile",
    "KML",
];
#[cfg(target_os = "macos")]
pub const MACOS_SYSTEM_CA_BUNDLE: &str = "/etc/ssl/cert.pem";
#[cfg(windows)]
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

/// Suppress console window creation on Windows for background CLI probes and workers.
/// Never apply this to interactive desktop GUI launchers (`explorer`, `rundll32`, QGIS GUI).
pub fn apply_no_window(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW_FLAG);
    }
    #[cfg(not(windows))]
    let _ = command;
}

type ProjContext = *mut c_void;
type ProjContextCreate = unsafe extern "C" fn() -> ProjContext;
type ProjContextDestroy = unsafe extern "C" fn(ProjContext);
type ProjContextSetEnableNetwork = unsafe extern "C" fn(ProjContext, c_int);
type ProjContextSetSearchPaths = unsafe extern "C" fn(ProjContext, c_int, *const *const c_char);
type ProjContextSetDatabasePath = unsafe extern "C" fn(
    ProjContext,
    *const c_char,
    *const *const c_char,
    *const *const c_char,
) -> c_int;

#[repr(C)]
struct ProjInfo {
    major: c_int,
    minor: c_int,
    patch: c_int,
    release: *const c_char,
    version: *const c_char,
    searchpath: *const c_char,
    paths: *const *const c_char,
    path_count: usize,
}

type ProjInfoFn = unsafe extern "C" fn() -> ProjInfo;

pub(crate) struct ProjContextGuard {
    context: ProjContext,
    destroy: ProjContextDestroy,
}

impl ProjContextGuard {
    pub(crate) fn raw(&self) -> ProjContext {
        self.context
    }

    #[cfg(test)]
    pub(crate) fn for_test(context: ProjContext, destroy: ProjContextDestroy) -> Self {
        Self { context, destroy }
    }
}

impl Drop for ProjContextGuard {
    fn drop(&mut self) {
        if !self.context.is_null() {
            unsafe { (self.destroy)(self.context) };
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeFileManifest {
    pub relative_path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeGisRuntimeManifest {
    pub schema_version: u32,
    pub runtime_id: String,
    pub gdal_version: String,
    pub proj_version: String,
    pub gdal_library: String,
    pub proj_library: String,
    pub proj_data_dir: String,
    pub gdal_data_dir: String,
    pub proj_network: String,
    pub drivers: Vec<String>,
    #[serde(default)]
    pub files: Vec<RuntimeFileManifest>,
}

/// Cheap, immutable identity for the adjacent product runtime. Constructing
/// this value reads only `manifest.json`; it never walks the runtime tree,
/// hashes payload files, loads GDAL/PROJ, or opens a vertical-grid payload.
#[derive(Clone, Debug)]
pub struct NativeGisRuntimeIdentity {
    root: PathBuf,
    manifest: NativeGisRuntimeManifest,
    manifest_sha256: String,
}

impl NativeGisRuntimeIdentity {
    pub fn from_product_root(root: impl AsRef<Path>) -> Result<Self, NativeGisError> {
        let root = root.as_ref().to_path_buf();
        let raw = fs::read(root.join("manifest.json"))
            .map_err(|_| unavailable("product-owned native GIS manifest is missing"))?;
        let manifest: NativeGisRuntimeManifest = serde_json::from_slice(&raw)
            .map_err(|_| unavailable("product-owned native GIS manifest is invalid"))?;
        validate_manifest_identity(&manifest)?;
        let mut digest = Sha256::new();
        digest.update(&raw);
        Ok(Self {
            root,
            manifest,
            manifest_sha256: format!("{:x}", digest.finalize()),
        })
    }

    pub fn from_product_root_for_proj(root: impl AsRef<Path>) -> Result<Self, NativeGisError> {
        let root = root.as_ref().to_path_buf();
        let raw = fs::read(root.join("manifest.json"))
            .map_err(|_| unavailable("product-owned native GIS manifest is missing"))?;
        let manifest: NativeGisRuntimeManifest = serde_json::from_slice(&raw)
            .map_err(|_| unavailable("product-owned native GIS manifest is invalid"))?;
        validate_manifest_identity_for_proj(&manifest)?;
        let mut digest = Sha256::new();
        digest.update(&raw);
        Ok(Self {
            root,
            manifest,
            manifest_sha256: format!("{:x}", digest.finalize()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn runtime_id(&self) -> &str {
        &self.manifest.runtime_id
    }

    pub fn manifest_sha256(&self) -> &str {
        &self.manifest_sha256
    }

    pub fn manifest(&self) -> &NativeGisRuntimeManifest {
        &self.manifest
    }
}

type GdalAllRegisterFn = unsafe extern "C" fn();
type CplSetConfigOptionFn = unsafe extern "C" fn(*const c_char, *const c_char);
type OsrSetProjSearchPathsFn = unsafe extern "C" fn(*const *const c_char);
type GdalGetDriverByNameFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type OgrGCreateFromWktFn =
    unsafe extern "C" fn(*mut *mut c_char, *mut c_void, *mut *mut c_void) -> c_int;
type OgrGBufferFn = unsafe extern "C" fn(*mut c_void, f64, c_int) -> *mut c_void;
type OgrGDestroyGeometryFn = unsafe extern "C" fn(*mut c_void);
type CplGetThreadLocalConfigOptionFn =
    unsafe extern "C" fn(*const c_char, *const c_char) -> *const c_char;
type CplSetThreadLocalConfigOptionFn = unsafe extern "C" fn(*const c_char, *const c_char);

/// Pure helper returning the mandatory in-process GDAL config options pinned
/// before `GDALAllRegister()` so host QGIS/Homebrew env vars can never leak in.
fn core_pinned_gdal_options() -> Vec<(&'static str, &'static str)> {
    #[cfg(target_os = "macos")]
    {
        vec![
            ("PROJ_NETWORK", "OFF"),
            ("CPL_CURL_VERBOSE", "NO"),
            ("GDAL_DRIVER_PATH", ""),
            ("CURL_CA_BUNDLE", MACOS_SYSTEM_CA_BUNDLE),
        ]
    }
    #[cfg(not(target_os = "macos"))]
    {
        vec![
            ("PROJ_NETWORK", "OFF"),
            ("CPL_CURL_VERBOSE", "NO"),
            ("GDAL_DRIVER_PATH", ""),
        ]
    }
}

pub(crate) struct ThreadLocalGdalConfigGuard {
    set_tl: CplSetThreadLocalConfigOptionFn,
    saved: Vec<(CString, Option<CString>)>,
}

impl ThreadLocalGdalConfigGuard {
    pub(crate) unsafe fn push(
        runtime: &NativeGisRuntime,
        overrides: &[(&str, &str)],
    ) -> Result<Self, NativeGisError> {
        let get_tl = *runtime
            .gdal_symbol::<CplGetThreadLocalConfigOptionFn>(b"CPLGetThreadLocalConfigOption\0")?;
        let set_tl = *runtime
            .gdal_symbol::<CplSetThreadLocalConfigOptionFn>(b"CPLSetThreadLocalConfigOption\0")?;
        let mut saved = Vec::with_capacity(overrides.len());
        for &(key, value) in overrides {
            let key_c = CString::new(key).expect("static config key");
            let val_c = CString::new(value).expect("static config value");
            let prev_ptr = get_tl(key_c.as_ptr(), std::ptr::null());
            let prev_c = if prev_ptr.is_null() {
                None
            } else {
                Some(std::ffi::CStr::from_ptr(prev_ptr).to_owned())
            };
            set_tl(key_c.as_ptr(), val_c.as_ptr());
            saved.push((key_c, prev_c));
        }
        Ok(Self { set_tl, saved })
    }
}

impl Drop for ThreadLocalGdalConfigGuard {
    fn drop(&mut self) {
        for (key_c, prev_opt) in self.saved.iter().rev() {
            let ptr = prev_opt.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
            unsafe { (self.set_tl)(key_c.as_ptr(), ptr) };
        }
    }
}

struct LoadedGisLibraries {
    gdal: Option<Library>,
    proj: Library,
    #[cfg(windows)]
    _dll_directory: ProductDllDirectory,
}

enum LibraryLoadFailure {
    #[cfg(windows)]
    DirectoryInvalid { label: &'static str },
    #[cfg(windows)]
    DirectoryRegisterFailed { label: &'static str },
    LibraryLoadFailed {
        label: &'static str,
        path: PathBuf,
        error: libloading::Error,
    },
}

impl LibraryLoadFailure {
    fn into_native_error(self) -> NativeGisError {
        match self {
            #[cfg(windows)]
            Self::DirectoryInvalid { label } => {
                unavailable(format!("product-owned {label} DLL directory is invalid"))
            }
            #[cfg(windows)]
            Self::DirectoryRegisterFailed { label } => unavailable(format!(
                "product-owned {label} DLL directory could not be registered"
            )),
            Self::LibraryLoadFailed { label, path, error } => unavailable(format!(
                "product-owned {label} runtime could not be loaded from {}: {error:?}",
                path.display()
            )),
        }
    }

    fn into_sanitized_message(self) -> String {
        match self {
            #[cfg(windows)]
            Self::DirectoryInvalid { label } => format!(
                "{label} 动态库目录无效，请前往「设置 → 运行环境与工具」重新安装 Native GIS 引擎"
            ),
            #[cfg(windows)]
            Self::DirectoryRegisterFailed { label } => format!(
                "{label} 动态库目录无法注册，请前往「设置 → 运行环境与工具」重新安装 Native GIS 引擎"
            ),
            Self::LibraryLoadFailed { label, error, .. } => sanitized_loader_failure(label, &error),
        }
    }
}

fn load_raw_library(path: &Path, label: &'static str) -> Result<Library, LibraryLoadFailure> {
    unsafe { load_library_with_product_search_path(path) }.map_err(|error| {
        LibraryLoadFailure::LibraryLoadFailed {
            label,
            path: path.to_path_buf(),
            error,
        }
    })
}

#[cfg(windows)]
fn register_dll_directory(
    lib_path: &Path,
    label: &'static str,
) -> Result<ProductDllDirectory, LibraryLoadFailure> {
    let parent = lib_path
        .parent()
        .ok_or(LibraryLoadFailure::DirectoryInvalid { label })?;
    ProductDllDirectory::add(parent)
        .map_err(|_| LibraryLoadFailure::DirectoryRegisterFailed { label })
}

/// Single shared loader for full GDAL + PROJ runtime execution and preflight
/// probing. Always registers only GDAL's directory on Windows and loads GDAL
/// before PROJ so preflight probing can never diverge from runtime execution.
fn load_gdal_and_proj_libraries(
    gdal_path: &Path,
    proj_path: &Path,
) -> Result<LoadedGisLibraries, LibraryLoadFailure> {
    #[cfg(windows)]
    let dll_directory = register_dll_directory(gdal_path, "GDAL")?;
    let gdal = load_raw_library(gdal_path, "GDAL")?;
    let proj = load_raw_library(proj_path, "PROJ")?;
    Ok(LoadedGisLibraries {
        gdal: Some(gdal),
        proj,
        #[cfg(windows)]
        _dll_directory: dll_directory,
    })
}

/// Single shared loader for PROJ-only coordinate runtime execution and
/// preflight probing. Always registers only PROJ's directory on Windows.
fn load_proj_only_library(proj_path: &Path) -> Result<LoadedGisLibraries, LibraryLoadFailure> {
    #[cfg(windows)]
    let dll_directory = register_dll_directory(proj_path, "PROJ")?;
    let proj = load_raw_library(proj_path, "PROJ")?;
    Ok(LoadedGisLibraries {
        gdal: None,
        proj,
        #[cfg(windows)]
        _dll_directory: dll_directory,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    primary: u64,
    secondary: u64,
}

impl FileIdentity {
    fn from_path(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self {
                primary: meta.dev(),
                secondary: meta.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            let modified_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            Some(Self {
                primary: meta.len(),
                secondary: modified_ns,
            })
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CacheMatchState {
    Match,
    HotSwappedNeedsRestart,
}

fn evaluate_loaded_library_cache_state(
    cached_manifest_sha: &str,
    requested_manifest_sha: &str,
    cached_ids: (Option<FileIdentity>, Option<FileIdentity>),
    current_ids: (Option<FileIdentity>, Option<FileIdentity>),
) -> CacheMatchState {
    if !cached_manifest_sha.is_empty()
        && !requested_manifest_sha.is_empty()
        && !cached_manifest_sha.eq_ignore_ascii_case(requested_manifest_sha)
    {
        return CacheMatchState::HotSwappedNeedsRestart;
    }
    if cached_ids.0.is_some() && current_ids.0.is_some() && cached_ids.0 != current_ids.0 {
        return CacheMatchState::HotSwappedNeedsRestart;
    }
    if cached_ids.1.is_some() && current_ids.1.is_some() && cached_ids.1 != current_ids.1 {
        return CacheMatchState::HotSwappedNeedsRestart;
    }
    CacheMatchState::Match
}

const HOT_SWAP_RESTART_MESSAGE: &str =
    "NATIVE_GIS_RESTART_REQUIRED: 检测到新版本 Native GIS 引擎已安装，当前进程仍驻留旧版动态库，请重启 EOStage 以完成切换";

struct CachedGisLibraryEntry {
    libraries: Arc<LoadedGisLibraries>,
    manifest_sha256: String,
    file_identities: (Option<FileIdentity>, Option<FileIdentity>),
}

type LoadedGisLibraryCache = HashMap<(Option<PathBuf>, PathBuf), CachedGisLibraryEntry>;

static LOADED_GIS_LIBRARIES: OnceLock<Mutex<LoadedGisLibraryCache>> = OnceLock::new();
static GDAL_REGISTERED_HANDLES: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();

pub struct NativeGisRuntime {
    root: PathBuf,
    manifest: NativeGisRuntimeManifest,
    manifest_sha256: String,
    libraries: Arc<LoadedGisLibraries>,
}

impl NativeGisRuntime {
    pub fn load_identity(identity: &NativeGisRuntimeIdentity) -> Result<Self, NativeGisError> {
        let root = identity.root();
        let manifest = identity.manifest().clone();
        validate_manifest(root, &manifest)?;
        let gdal_path = root.join(&manifest.gdal_library);
        let proj_path = root.join(&manifest.proj_library);
        let canonical_key = (
            Some(fs::canonicalize(&gdal_path).unwrap_or_else(|_| gdal_path.clone())),
            fs::canonicalize(&proj_path).unwrap_or_else(|_| proj_path.clone()),
        );
        let current_ids = (
            FileIdentity::from_path(&gdal_path),
            FileIdentity::from_path(&proj_path),
        );
        let cache = LOADED_GIS_LIBRARIES.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let libraries = if let Some(existing) = guard.get(&canonical_key) {
            if evaluate_loaded_library_cache_state(
                &existing.manifest_sha256,
                identity.manifest_sha256(),
                existing.file_identities,
                current_ids,
            ) == CacheMatchState::HotSwappedNeedsRestart
            {
                return Err(unavailable(HOT_SWAP_RESTART_MESSAGE));
            }
            Arc::clone(&existing.libraries)
        } else {
            let loaded = Arc::new(
                load_gdal_and_proj_libraries(&gdal_path, &proj_path)
                    .map_err(LibraryLoadFailure::into_native_error)?,
            );
            guard.insert(
                canonical_key,
                CachedGisLibraryEntry {
                    libraries: Arc::clone(&loaded),
                    manifest_sha256: identity.manifest_sha256().to_owned(),
                    file_identities: current_ids,
                },
            );
            loaded
        };
        drop(guard);
        Ok(Self {
            root: root.to_path_buf(),
            manifest,
            manifest_sha256: identity.manifest_sha256().to_owned(),
            libraries,
        })
    }

    pub fn load_identity_for_proj(
        identity: &NativeGisRuntimeIdentity,
    ) -> Result<Self, NativeGisError> {
        let root = identity.root();
        let manifest = identity.manifest().clone();
        validate_manifest_for_proj(root, &manifest)?;
        let proj_path = root.join(&manifest.proj_library);
        let canonical_key = (
            None,
            fs::canonicalize(&proj_path).unwrap_or_else(|_| proj_path.clone()),
        );
        let current_ids = (None, FileIdentity::from_path(&proj_path));
        let cache = LOADED_GIS_LIBRARIES.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let libraries = if let Some(existing) = guard.get(&canonical_key) {
            if evaluate_loaded_library_cache_state(
                &existing.manifest_sha256,
                identity.manifest_sha256(),
                existing.file_identities,
                current_ids,
            ) == CacheMatchState::HotSwappedNeedsRestart
            {
                return Err(unavailable(HOT_SWAP_RESTART_MESSAGE));
            }
            Arc::clone(&existing.libraries)
        } else {
            let loaded = Arc::new(
                load_proj_only_library(&proj_path)
                    .map_err(LibraryLoadFailure::into_native_error)?,
            );
            guard.insert(
                canonical_key,
                CachedGisLibraryEntry {
                    libraries: Arc::clone(&loaded),
                    manifest_sha256: identity.manifest_sha256().to_owned(),
                    file_identities: current_ids,
                },
            );
            loaded
        };
        drop(guard);
        let runtime = Self {
            root: root.to_path_buf(),
            manifest,
            manifest_sha256: identity.manifest_sha256().to_owned(),
            libraries,
        };
        runtime.verify_proj_version()?;
        Ok(runtime)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn manifest(&self) -> &NativeGisRuntimeManifest {
        &self.manifest
    }

    pub fn manifest_sha256(&self) -> &str {
        &self.manifest_sha256
    }

    pub(crate) fn verify_proj_version(&self) -> Result<(), NativeGisError> {
        let info = unsafe { self.proj_symbol::<ProjInfoFn>(b"proj_info\0")?() };
        let version = if info.version.is_null() {
            String::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(info.version) }
                .to_string_lossy()
                .into_owned()
        };
        if version != self.manifest.proj_version {
            return Err(error(
                NativeGisErrorCode::GisEngineUnavailable,
                format!(
                    "实际 PROJ runtime 版本 {} 与 manifest 版本 {} 不一致",
                    if version.is_empty() {
                        "<missing>"
                    } else {
                        &version
                    },
                    self.manifest.proj_version
                ),
            ));
        }
        Ok(())
    }

    pub(crate) fn supports_driver(&self, driver: &str) -> bool {
        self.manifest
            .drivers
            .iter()
            .any(|candidate| candidate == driver)
    }

    pub(crate) unsafe fn gdal_symbol<T>(
        &self,
        name: &[u8],
    ) -> Result<libloading::Symbol<'_, T>, NativeGisError> {
        let symbol_name = String::from_utf8_lossy(name)
            .trim_end_matches('\0')
            .to_owned();
        self.libraries
            .gdal
            .as_ref()
            .and_then(|library| library.get(name).ok())
            .ok_or_else(|| {
                unavailable(format!(
                    "required GDAL runtime symbol is unavailable: {symbol_name}"
                ))
            })
    }

    pub(crate) unsafe fn proj_symbol<T>(
        &self,
        name: &[u8],
    ) -> Result<libloading::Symbol<'_, T>, NativeGisError> {
        let symbol_name = String::from_utf8_lossy(name)
            .trim_end_matches('\0')
            .to_owned();
        self.libraries.proj.get(name).map_err(|_| {
            unavailable(format!(
                "required PROJ runtime symbol is unavailable: {symbol_name}"
            ))
        })
    }

    fn data_dir_cstrings(&self) -> Result<(CString, CString), NativeGisError> {
        let proj_data = CString::new(
            self.root
                .join(&self.manifest.proj_data_dir)
                .to_string_lossy()
                .as_bytes(),
        )
        .map_err(|_| unavailable("PROJ data directory path encoding is invalid"))?;
        let gdal_data = CString::new(
            self.root
                .join(&self.manifest.gdal_data_dir)
                .to_string_lossy()
                .as_bytes(),
        )
        .map_err(|_| unavailable("GDAL data directory path encoding is invalid"))?;
        Ok((proj_data, gdal_data))
    }

    /// Apply mandatory in-process GDAL/PROJ config pinning (never mutating the
    /// multi-threaded process environment). Caller must hold
    /// `GDAL_REGISTERED_HANDLES`.
    unsafe fn pin_gdal_and_proj_options_locked(
        &self,
        extra_options: &[(&str, &str)],
        proj_data: &std::ffi::CStr,
        gdal_data: &std::ffi::CStr,
    ) -> Result<(), NativeGisError> {
        let set_config = *self.gdal_symbol::<CplSetConfigOptionFn>(b"CPLSetConfigOption\0")?;
        for &(key, value) in extra_options {
            let key_c = CString::new(key).expect("static config key");
            let val_c = CString::new(value).expect("static config value");
            set_config(key_c.as_ptr(), val_c.as_ptr());
        }
        // Core pinned isolation keys always win over caller-supplied options.
        for (key, value) in core_pinned_gdal_options() {
            let key_c = CString::new(key).expect("static config key");
            let val_c = CString::new(value).expect("static config value");
            set_config(key_c.as_ptr(), val_c.as_ptr());
        }
        let proj_key = CString::new("PROJ_DATA").expect("static config key");
        set_config(proj_key.as_ptr(), proj_data.as_ptr());
        let gdal_key = CString::new("GDAL_DATA").expect("static config key");
        set_config(gdal_key.as_ptr(), gdal_data.as_ptr());

        if let Ok(set_osr_paths) =
            self.gdal_symbol::<OsrSetProjSearchPathsFn>(b"OSRSetPROJSearchPaths\0")
        {
            let paths = [proj_data.as_ptr(), std::ptr::null()];
            set_osr_paths(paths.as_ptr());
        }
        Ok(())
    }

    pub(crate) fn configure_gdal_options(
        &self,
        options: &[(&str, &str)],
        proj_data: &std::ffi::CStr,
        gdal_data: &std::ffi::CStr,
    ) -> Result<(), NativeGisError> {
        let lock = GDAL_REGISTERED_HANDLES.get_or_init(|| Mutex::new(HashSet::new()));
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unsafe { self.pin_gdal_and_proj_options_locked(options, proj_data, gdal_data) }
    }

    pub(crate) fn ensure_gdal_registered(&self) -> Result<(), NativeGisError> {
        let (proj_data, gdal_data) = self.data_dir_cstrings()?;
        self.ensure_gdal_registered_with_data_dirs(&proj_data, &gdal_data)
    }

    pub(crate) fn configure_and_register_gdal(
        &self,
        options: &[(&str, &str)],
        proj_data: &std::ffi::CStr,
        gdal_data: &std::ffi::CStr,
    ) -> Result<(), NativeGisError> {
        let lock = GDAL_REGISTERED_HANDLES.get_or_init(|| Mutex::new(HashSet::new()));
        let mut registered = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        unsafe {
            self.pin_gdal_and_proj_options_locked(options, proj_data, gdal_data)?;
            let handle_key = Arc::as_ptr(&self.libraries) as usize;
            if !registered.contains(&handle_key) {
                let register = *self.gdal_symbol::<GdalAllRegisterFn>(b"GDALAllRegister\0")?;
                register();
                registered.insert(handle_key);
            }
        }
        Ok(())
    }

    pub(crate) fn ensure_gdal_registered_with_data_dirs(
        &self,
        proj_data: &std::ffi::CStr,
        gdal_data: &std::ffi::CStr,
    ) -> Result<(), NativeGisError> {
        let lock = GDAL_REGISTERED_HANDLES.get_or_init(|| Mutex::new(HashSet::new()));
        let mut registered = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let handle_key = Arc::as_ptr(&self.libraries) as usize;
        if !registered.contains(&handle_key) {
            unsafe {
                self.pin_gdal_and_proj_options_locked(&[], proj_data, gdal_data)?;
                let register = *self.gdal_symbol::<GdalAllRegisterFn>(b"GDALAllRegister\0")?;
                register();
            }
            registered.insert(handle_key);
        }
        Ok(())
    }

    pub(crate) fn create_proj_context(&self) -> Result<ProjContextGuard, NativeGisError> {
        self.create_proj_context_with_search_paths(&[])
    }

    pub(crate) fn create_proj_context_with_search_paths(
        &self,
        additional_paths: &[&Path],
    ) -> Result<ProjContextGuard, NativeGisError> {
        let mut search_paths = vec![self.root.join(&self.manifest.proj_data_dir)];
        search_paths.extend(additional_paths.iter().map(|path| (*path).to_path_buf()));
        let search_path_strings = search_paths
            .iter()
            .map(|path| {
                CString::new(path.to_string_lossy().as_bytes())
                    .map_err(|_| unavailable("PROJ 搜索路径编码无效"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let search_path_ptrs = search_path_strings
            .iter()
            .map(|path| path.as_ptr())
            .collect::<Vec<_>>();
        let database_path = CString::new(
            self.root
                .join(&self.manifest.proj_data_dir)
                .join("proj.db")
                .to_string_lossy()
                .as_bytes(),
        )
        .map_err(|_| unavailable("PROJ 数据库路径编码无效"))?;
        let empty_auxiliary_path = CString::new("").expect("static empty PROJ auxiliary path");
        let auxiliary_paths = [empty_auxiliary_path.as_ptr(), std::ptr::null()];
        unsafe {
            let create = *self.proj_symbol::<ProjContextCreate>(b"proj_context_create\0")?;
            let destroy = *self.proj_symbol::<ProjContextDestroy>(b"proj_context_destroy\0")?;
            let set_network = *self
                .proj_symbol::<ProjContextSetEnableNetwork>(b"proj_context_set_enable_network\0")?;
            let set_search_paths = *self
                .proj_symbol::<ProjContextSetSearchPaths>(b"proj_context_set_search_paths\0")?;
            let set_database_path = *self
                .proj_symbol::<ProjContextSetDatabasePath>(b"proj_context_set_database_path\0")?;
            let context = create();
            if context.is_null() {
                return Err(unavailable(
                    "product-owned PROJ context could not be created",
                ));
            }
            let guard = ProjContextGuard { context, destroy };
            set_search_paths(
                context,
                search_path_ptrs.len() as c_int,
                search_path_ptrs.as_ptr(),
            );
            // Pin the packaged database. PROJ treats an empty auxiliary list as
            // "inherit PROJ_AUX_DB", so pass one empty filename instead: SQLite
            // opens it as an empty temporary database and the inherited path is
            // never consulted or attached.
            if set_database_path(
                context,
                database_path.as_ptr(),
                auxiliary_paths.as_ptr(),
                std::ptr::null(),
            ) != 1
            {
                return Err(unavailable(
                    "product-owned PROJ database could not be pinned",
                ));
            }
            set_network(context, 0);
            Ok(guard)
        }
    }
}

#[cfg(windows)]
struct ProductDllDirectory {
    // The Windows API treats this as an opaque cookie.  Store its numeric
    // value so the runtime can be shared by the Application Service's
    // Send+Sync operation port without exposing a raw pointer to Rust's
    // auto-trait analysis; it is cast back only for RemoveDllDirectory.
    cookie: usize,
}

#[cfg(windows)]
impl ProductDllDirectory {
    fn add(path: &Path) -> Result<Self, NativeGisError> {
        if !path.is_absolute() {
            return Err(unavailable(
                "product-owned native GIS DLL directory must be absolute",
            ));
        }
        let wide = path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        let cookie = unsafe { AddDllDirectory(wide.as_ptr()) };
        if cookie.is_null() {
            return Err(unavailable(
                "product-owned native GIS DLL directory could not be registered",
            ));
        }
        Ok(Self {
            cookie: cookie as usize,
        })
    }
}

#[cfg(windows)]
impl Drop for ProductDllDirectory {
    fn drop(&mut self) {
        unsafe {
            RemoveDllDirectory(self.cookie as *mut c_void);
        }
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn AddDllDirectory(new_directory: *const u16) -> *mut c_void;
    fn RemoveDllDirectory(cookie: *mut c_void) -> i32;
}

#[cfg(windows)]
unsafe fn load_library_with_product_search_path(path: &Path) -> Result<Library, libloading::Error> {
    use libloading::os::windows::{
        Library as WindowsLibrary, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    };

    // The product runtime is a private DLL closure.  Ask the Windows loader to
    // resolve dependencies from the loaded DLL's own directory and the normal
    // system directories only; do not consult the process PATH, Conda, QGIS,
    // or an inherited GDAL plugin directory.
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
    WindowsLibrary::load_with_flags(path, flags).map(Into::into)
}

#[cfg(not(windows))]
unsafe fn load_library_with_product_search_path(path: &Path) -> Result<Library, libloading::Error> {
    Library::new(path)
}

fn sanitized_loader_failure(label: &str, error: &libloading::Error) -> String {
    classify_loader_failure(label, &error.to_string())
}

fn classify_loader_failure(label: &str, raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("quarantine") || lower.contains("com.apple.quarantine") {
        return format!(
            "{label} 动态库被 macOS 隔离属性拦截（quarantine），请前往「设置 → 运行环境与工具」重新安装 Native GIS 引擎"
        );
    }
    if lower.contains("code signature")
        || lower.contains("team id")
        || lower.contains("library validation")
        || lower.contains("mapping process and mapped file")
    {
        return format!(
            "{label} 动态库签名或 Team ID 校验未通过（macOS Library Validation），请确认宿主与 Native GIS 引擎签名来源一致或重新安装"
        );
    }
    if lower.contains("built for macos") {
        return format!(
            "{label} 动态库要求的 macOS 系统版本高于当前系统，请升级至 macOS 12.0 及以上或重新安装适配版本"
        );
    }

    // Search after common OS loader missing-dependency markers first so we
    // surface the missing dependency basename (e.g. libsimdjson.36.dylib)
    // rather than the top-level library being opened, and never emit full
    // host filesystem paths.
    let marker_slice = [
        "Library not loaded:",
        "cannot open shared object file:",
        "dependent library",
    ]
    .iter()
    .find_map(|marker| raw.find(marker).map(|idx| &raw[idx + marker.len()..]));
    let missing_lib = marker_slice.and_then(|tail| {
        tail.split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ',' | ')' | '('))
            .find(|tok| {
                let lower = tok.to_ascii_lowercase();
                lower.ends_with(".dylib") || lower.ends_with(".dll") || lower.contains(".so")
            })
            .and_then(|tok| Path::new(tok).file_name().and_then(|n| n.to_str()))
            .filter(|name| {
                !name.is_empty()
                    && name.len() <= 96
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
            })
    });
    match missing_lib {
        Some(lib) => format!(
            "{label} 动态库加载失败（缺少依赖 {lib} 或库已损坏），请前往「设置 → 运行环境与工具」重新安装 Native GIS 引擎"
        ),
        None => format!(
            "{label} 动态库加载失败（缺少系统依赖或库已损坏），请前往「设置 → 运行环境与工具」重新安装 Native GIS 引擎"
        ),
    }
}

/// Probe that both `gdal_library` and `proj_library` in `manifest` can
/// actually be loaded using the exact same helper, search-path registration,
/// and load order (GDAL first, then PROJ) as [`NativeGisRuntime::load_identity`].
/// Failures are NEVER cached so reinstalling the runtime or repairing system
/// libraries recovers cleanly. Returns a sanitized error message without full
/// host filesystem paths.
pub fn probe_runtime_libraries(
    root: &Path,
    manifest: &NativeGisRuntimeManifest,
) -> Result<(), String> {
    let gdal_path = root.join(&manifest.gdal_library);
    let proj_path = root.join(&manifest.proj_library);
    let canonical_key = (
        Some(fs::canonicalize(&gdal_path).unwrap_or_else(|_| gdal_path.clone())),
        fs::canonicalize(&proj_path).unwrap_or_else(|_| proj_path.clone()),
    );
    let current_ids = (
        FileIdentity::from_path(&gdal_path),
        FileIdentity::from_path(&proj_path),
    );
    if let Some(cache) = LOADED_GIS_LIBRARIES.get() {
        let guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.get(&canonical_key) {
            if evaluate_loaded_library_cache_state("", "", existing.file_identities, current_ids)
                == CacheMatchState::HotSwappedNeedsRestart
            {
                return Err(HOT_SWAP_RESTART_MESSAGE.to_owned());
            }
            return Ok(());
        }
    }
    let loaded = load_gdal_and_proj_libraries(&gdal_path, &proj_path)
        .map_err(LibraryLoadFailure::into_sanitized_message)?;
    drop(loaded);
    Ok(())
}

/// Strictly probe a native GIS runtime bundle by loading GDAL + PROJ, pinning
/// `GDAL_DATA`, `PROJ_DATA`, `GDAL_DRIVER_PATH`, `PROJ_NETWORK=OFF`, macOS
/// `CURL_CA_BUNDLE`, and `OSRSetPROJSearchPaths`, registering drivers, verifying
/// all required drivers and (when `require_extended_capabilities` is true) GEOS
/// geometry buffering, and verifying `proj_info` + pinned `proj.db` context.
///
/// Intended to be invoked inside an isolated child process before swapping a
/// newly downloaded bundle into live `runtime/gis`.
pub fn probe_runtime_capabilities(
    root: &Path,
    manifest: &NativeGisRuntimeManifest,
    require_extended_capabilities: bool,
) -> Result<(), String> {
    validate_manifest(root, manifest).map_err(|e| e.to_string())?;
    let gdal_path = root.join(&manifest.gdal_library);
    let proj_path = root.join(&manifest.proj_library);
    let loaded = Arc::new(
        load_gdal_and_proj_libraries(&gdal_path, &proj_path)
            .map_err(LibraryLoadFailure::into_sanitized_message)?,
    );
    let runtime = NativeGisRuntime {
        root: root.to_path_buf(),
        manifest: manifest.clone(),
        manifest_sha256: String::new(),
        libraries: loaded,
    };

    runtime.verify_proj_version().map_err(|e| e.to_string())?;
    let _proj_ctx = runtime.create_proj_context().map_err(|e| e.to_string())?;
    runtime
        .ensure_gdal_registered()
        .map_err(|e| e.to_string())?;

    let get_driver = unsafe {
        *runtime
            .gdal_symbol::<GdalGetDriverByNameFn>(b"GDALGetDriverByName\0")
            .map_err(|e| e.to_string())?
    };
    let required_drivers: &[&str] = if require_extended_capabilities {
        REQUIRED_EXTENDED_GIS_DRIVERS
    } else {
        SUPPORTED_GIS_DRIVERS
    };
    let mut missing = Vec::new();
    for driver in required_drivers {
        let name_c = CString::new(*driver).map_err(|_| "invalid driver name".to_owned())?;
        let drv = unsafe { get_driver(name_c.as_ptr()) };
        if drv.is_null() {
            missing.push(*driver);
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "NATIVE_GIS_PROBE_MISSING_DRIVERS: 缺少必需驱动: {}",
            missing.join(", ")
        ));
    }

    if require_extended_capabilities {
        unsafe {
            let from_wkt = *runtime
                .gdal_symbol::<OgrGCreateFromWktFn>(b"OGR_G_CreateFromWkt\0")
                .map_err(|e| e.to_string())?;
            let buffer_fn = *runtime
                .gdal_symbol::<OgrGBufferFn>(b"OGR_G_Buffer\0")
                .map_err(|e| e.to_string())?;
            let destroy_fn = *runtime
                .gdal_symbol::<OgrGDestroyGeometryFn>(b"OGR_G_DestroyGeometry\0")
                .map_err(|e| e.to_string())?;
            let mut wkt_bytes = b"POINT (120.0 30.0)\0".to_vec();
            let mut wkt_ptr = wkt_bytes.as_mut_ptr().cast::<c_char>();
            let mut geom: *mut c_void = std::ptr::null_mut();
            let rc = from_wkt(&mut wkt_ptr, std::ptr::null_mut(), &mut geom);
            if rc != 0 || geom.is_null() {
                return Err("NATIVE_GIS_PROBE_GEOS_FAILED: OGR_G_CreateFromWkt 失败".to_owned());
            }
            let buffered = buffer_fn(geom, 0.5, 8);
            destroy_fn(geom);
            if buffered.is_null() {
                return Err(
                    "NATIVE_GIS_PROBE_GEOS_FAILED: OGR_G_Buffer 返回空指针（GEOS 不可用）"
                        .to_owned(),
                );
            }
            destroy_fn(buffered);
        }
    }
    Ok(())
}

/// Probe that `proj_library` in `manifest` can be loaded using the exact same
/// helper and Windows DLL search-path registration as
/// [`NativeGisRuntime::load_identity_for_proj`], without requiring GDAL to be
/// loadable. Failures are NEVER cached.
pub fn probe_runtime_proj_library(
    root: &Path,
    manifest: &NativeGisRuntimeManifest,
) -> Result<(), String> {
    let proj_path = root.join(&manifest.proj_library);
    let canonical_key = (
        None,
        fs::canonicalize(&proj_path).unwrap_or_else(|_| proj_path.clone()),
    );
    let current_ids = (None, FileIdentity::from_path(&proj_path));
    if let Some(cache) = LOADED_GIS_LIBRARIES.get() {
        let guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.get(&canonical_key) {
            if evaluate_loaded_library_cache_state("", "", existing.file_identities, current_ids)
                == CacheMatchState::HotSwappedNeedsRestart
            {
                return Err(HOT_SWAP_RESTART_MESSAGE.to_owned());
            }
            return Ok(());
        }
    }
    let loaded =
        load_proj_only_library(&proj_path).map_err(LibraryLoadFailure::into_sanitized_message)?;
    drop(loaded);
    Ok(())
}

pub(crate) fn validate_manifest(
    root: &Path,
    manifest: &NativeGisRuntimeManifest,
) -> Result<(), NativeGisError> {
    validate_manifest_identity(manifest)?;
    let proj_db = root.join(&manifest.proj_data_dir).join("proj.db");
    if !proj_db.is_file() {
        return Err(unavailable("product-owned PROJ database is missing"));
    }
    for directory in [&manifest.proj_data_dir, &manifest.gdal_data_dir] {
        if !root.join(directory).is_dir() {
            return Err(unavailable("native GIS data directory is missing"));
        }
    }
    let mut declared_paths = BTreeSet::<String>::new();
    let mut base_paths = BTreeSet::<String>::new();
    for file in &manifest.files {
        if !declared_paths.insert(file.relative_path.clone()) {
            return Err(unavailable(
                "native GIS runtime manifest contains duplicate files",
            ));
        }
        if is_vertical_grid_path(&file.relative_path) {
            continue;
        }
        base_paths.insert(file.relative_path.clone());
        let path = root.join(&file.relative_path);
        let metadata =
            fs::metadata(&path).map_err(|_| unavailable("native GIS runtime file is missing"))?;
        if !metadata.is_file() || metadata.len() != file.bytes {
            return Err(unavailable(
                "native GIS runtime file size does not match its manifest",
            ));
        }
        let actual = sha256_file(&path)?;
        if !actual.eq_ignore_ascii_case(&file.sha256) {
            return Err(unavailable(
                "native GIS runtime file hash does not match its manifest",
            ));
        }
    }
    let mut actual_paths = BTreeSet::new();
    collect_runtime_files(root, root, &mut actual_paths)?;
    actual_paths.remove("manifest.json");
    if actual_paths != base_paths {
        return Err(unavailable(
            "native GIS runtime files do not exactly match the manifest",
        ));
    }
    Ok(())
}

pub(crate) fn validate_manifest_for_proj(
    root: &Path,
    manifest: &NativeGisRuntimeManifest,
) -> Result<(), NativeGisError> {
    validate_manifest_identity_for_proj(manifest)?;
    let proj_db = root.join(&manifest.proj_data_dir).join("proj.db");
    if !proj_db.is_file() {
        return Err(unavailable("product-owned PROJ database is missing"));
    }
    if !root.join(&manifest.proj_data_dir).is_dir() {
        return Err(unavailable("product-owned PROJ data directory is missing"));
    }
    let vertical_grids_key = runtime_path_compare_key("vertical-grids");
    let gdal_data_key = runtime_path_compare_key(&manifest.gdal_data_dir);
    let proj_data_key = runtime_path_compare_key(&manifest.proj_data_dir);
    let proj_library_key = runtime_path_compare_key(&manifest.proj_library);
    let gdal_library_key = runtime_path_compare_key(&manifest.gdal_library);
    if [
        &gdal_data_key,
        &proj_data_key,
        &proj_library_key,
        &gdal_library_key,
    ]
    .iter()
    .any(|path| path.is_empty())
        || path_is_within(&proj_data_key, &vertical_grids_key)
        || path_is_within(&proj_library_key, &vertical_grids_key)
        || path_is_within(&proj_data_key, &gdal_data_key)
        || path_is_within(&proj_library_key, &gdal_data_key)
        || path_is_within(&proj_data_key, &gdal_library_key)
        || path_is_within(&proj_library_key, &gdal_library_key)
        || path_is_within(&gdal_data_key, &proj_data_key)
        || path_is_within(&gdal_library_key, &proj_data_key)
        || path_is_within(&gdal_data_key, &proj_library_key)
    {
        return Err(unavailable(
            "native PROJ runtime paths must not overlap skipped runtime roots",
        ));
    }
    let mut declared_paths = BTreeSet::<String>::new();
    let mut base_paths = BTreeSet::<String>::new();
    for file in &manifest.files {
        if !declared_paths.insert(file.relative_path.clone()) {
            return Err(unavailable(
                "native GIS runtime manifest contains duplicate files",
            ));
        }
        let relative_key = runtime_path_key(&file.relative_path);
        let relative_compare_key = runtime_path_compare_key(&file.relative_path);
        if path_is_within(&relative_compare_key, &vertical_grids_key)
            || relative_compare_key == gdal_library_key
            || path_is_within(&relative_compare_key, &gdal_data_key)
        {
            continue;
        }
        base_paths.insert(relative_key);
        let path = root.join(&file.relative_path);
        let metadata =
            fs::metadata(&path).map_err(|_| unavailable("native GIS runtime file is missing"))?;
        if !metadata.is_file() || metadata.len() != file.bytes {
            return Err(unavailable(
                "native GIS runtime file size does not match its manifest",
            ));
        }
        let actual = sha256_file(&path)?;
        if !actual.eq_ignore_ascii_case(&file.sha256) {
            return Err(unavailable(
                "native GIS runtime file hash does not match its manifest",
            ));
        }
    }
    let mut actual_paths = BTreeSet::new();
    collect_proj_runtime_files(
        root,
        root,
        &vertical_grids_key,
        &gdal_data_key,
        &gdal_library_key,
        &mut actual_paths,
    )?;
    actual_paths.remove(&runtime_path_key("manifest.json"));
    if actual_paths != base_paths {
        return Err(unavailable(
            "native PROJ runtime files do not exactly match the manifest",
        ));
    }
    Ok(())
}

fn validate_manifest_identity_for_proj(
    manifest: &NativeGisRuntimeManifest,
) -> Result<(), NativeGisError> {
    validate_manifest_identity_common(manifest)
}

fn validate_manifest_identity(manifest: &NativeGisRuntimeManifest) -> Result<(), NativeGisError> {
    validate_manifest_identity_common(manifest)?;
    if manifest.gdal_version.trim().is_empty() {
        return Err(unavailable("native GIS runtime GDAL version is invalid"));
    }
    let allowed = SUPPORTED_GIS_DRIVERS
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let drivers = manifest
        .drivers
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    if drivers != allowed || manifest.drivers.len() != allowed.len() {
        return Err(error(
            NativeGisErrorCode::GisDriverUnavailable,
            "native GIS runtime driver list must be exactly GTiff and ENVI",
        ));
    }
    Ok(())
}

fn validate_manifest_identity_common(
    manifest: &NativeGisRuntimeManifest,
) -> Result<(), NativeGisError> {
    if manifest.schema_version != 1
        || manifest.runtime_id.trim().is_empty()
        || manifest.proj_version.trim().is_empty()
        || manifest.proj_network != "disabled"
    {
        return Err(unavailable(
            "native GIS runtime identity or explicit PROJ network policy is invalid",
        ));
    }
    for path in [
        &manifest.gdal_library,
        &manifest.proj_library,
        &manifest.proj_data_dir,
        &manifest.gdal_data_dir,
    ] {
        if !is_safe_relative_path(path) {
            return Err(unavailable(
                "native GIS runtime contains an unsafe relative path",
            ));
        }
    }
    let mut declared_paths = BTreeSet::new();
    for file in &manifest.files {
        if !is_safe_relative_path(&file.relative_path)
            || file.sha256.len() != 64
            || !file
                .sha256
                .chars()
                .all(|character| character.is_ascii_hexdigit())
        {
            return Err(unavailable("native GIS runtime file path is unsafe"));
        }
        if !declared_paths.insert(file.relative_path.clone()) {
            return Err(unavailable(
                "native GIS runtime manifest contains duplicate files",
            ));
        }
    }
    Ok(())
}

fn collect_runtime_files(
    root: &Path,
    current: &Path,
    files: &mut BTreeSet<String>,
) -> Result<(), NativeGisError> {
    for entry in fs::read_dir(current)
        .map_err(|_| unavailable("native GIS runtime directory cannot be read"))?
    {
        let entry = entry.map_err(|_| unavailable("native GIS runtime entry cannot be read"))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|_| unavailable("native GIS runtime entry type cannot be read"))?;
        if file_type.is_dir() {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| unavailable("native GIS runtime directory is outside its root"))?
                .to_string_lossy()
                .replace('\\', "/");
            if relative == "vertical-grids" {
                continue;
            }
            collect_runtime_files(root, &path, files)?;
        } else if file_type.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| unavailable("native GIS runtime file is outside its root"))?
                .to_string_lossy()
                .replace('\\', "/");
            if !is_safe_relative_path(&relative) {
                return Err(unavailable("native GIS runtime file path is unsafe"));
            }
            files.insert(relative);
        } else {
            return Err(unavailable(
                "native GIS runtime contains a non-regular filesystem entry",
            ));
        }
    }
    Ok(())
}

fn collect_proj_runtime_files(
    root: &Path,
    current: &Path,
    vertical_grids_key: &str,
    gdal_data_key: &str,
    gdal_library_key: &str,
    files: &mut BTreeSet<String>,
) -> Result<(), NativeGisError> {
    for entry in fs::read_dir(current)
        .map_err(|_| unavailable("native GIS runtime directory cannot be read"))?
    {
        let entry = entry.map_err(|_| unavailable("native GIS runtime entry cannot be read"))?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .map_err(|_| unavailable("native GIS runtime entry is outside its root"))?
            .to_string_lossy();
        let relative = if cfg!(windows) {
            relative.replace('\\', "/")
        } else {
            relative.into_owned()
        };
        let relative_key = runtime_path_key(&relative);
        let relative_compare_key = runtime_path_compare_key(&relative);
        if path_is_within(&relative_compare_key, vertical_grids_key)
            || path_is_within(&relative_compare_key, gdal_data_key)
            || relative_compare_key == gdal_library_key
        {
            continue;
        }
        let file_type = entry
            .file_type()
            .map_err(|_| unavailable("native GIS runtime entry type cannot be read"))?;
        if file_type.is_dir() {
            collect_proj_runtime_files(
                root,
                &path,
                vertical_grids_key,
                gdal_data_key,
                gdal_library_key,
                files,
            )?;
        } else if file_type.is_file() {
            if !is_safe_relative_path(&relative) {
                return Err(unavailable("native GIS runtime file path is unsafe"));
            }
            files.insert(relative_key);
        } else {
            return Err(unavailable(
                "native GIS runtime contains a non-regular filesystem entry",
            ));
        }
    }
    Ok(())
}

fn is_safe_relative_path(value: &str) -> bool {
    let path = Path::new(value);
    !path.as_os_str().is_empty()
        && path.components().all(|component| {
            !matches!(
                component,
                Component::RootDir | Component::Prefix(_) | Component::ParentDir
            )
        })
}

fn sha256_file(path: &Path) -> Result<String, NativeGisError> {
    let bytes =
        fs::read(path).map_err(|_| unavailable("native GIS runtime file cannot be read"))?;
    let mut digest = Sha256::new();
    digest.update(bytes);
    Ok(format!("{:x}", digest.finalize()))
}

fn unavailable(reason: impl Into<String>) -> NativeGisError {
    NativeGisError::contract(NativeGisErrorCode::GisEngineUnavailable, reason)
}

fn error(code: NativeGisErrorCode, reason: impl Into<String>) -> NativeGisError {
    NativeGisError::contract(code, reason)
}

fn is_vertical_grid_path(value: &str) -> bool {
    value == "vertical-grids" || value.starts_with("vertical-grids/")
}

fn runtime_path_key(value: &str) -> String {
    let normalized = if cfg!(windows) {
        value.replace('\\', "/")
    } else {
        value.to_owned()
    };
    normalized
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/")
}

fn runtime_path_compare_key(value: &str) -> String {
    let key = runtime_path_key(value);
    if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

fn path_is_within(path: &str, root: &str) -> bool {
    path == root
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Subprocess scratch directory budget and timeout policy (adapted from
/// `opengeos/RustGIS` `gdal_compat.rs`, Apache-2.0; see `THIRD-PARTY-NOTICES.md`).
/// Isolates external GIS subprocesses inside a dedicated scratch directory
/// (`CPL_TMPDIR`, `TMPDIR`, `TMP`, `TEMP`) and enforces byte-usage, file-count,
/// and wall-time quotas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubprocessScratchBudget {
    pub max_scratch_bytes: u64,
    pub max_scratch_files: usize,
    pub timeout: std::time::Duration,
    pub poll_interval: std::time::Duration,
}

impl Default for SubprocessScratchBudget {
    fn default() -> Self {
        Self {
            max_scratch_bytes: 512 * 1024 * 1024,
            max_scratch_files: 1_024,
            timeout: std::time::Duration::from_secs(60),
            poll_interval: std::time::Duration::from_millis(25),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubprocessScratchOutcome {
    pub status_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub peak_scratch_bytes: u64,
    pub peak_scratch_files: usize,
}

pub fn measure_directory_usage(root: &Path) -> Result<(u64, usize), NativeGisError> {
    fn walk(current: &Path, depth: usize) -> Result<(u64, usize), NativeGisError> {
        if depth > 16 {
            return Err(unavailable(
                "subprocess scratch directory exceeded maximum recursion depth",
            ));
        }
        let mut total_bytes = 0u64;
        let mut total_files = 0usize;
        let entries = fs::read_dir(current).map_err(|_| {
            unavailable("subprocess scratch directory cannot be read during quota check")
        })?;
        for entry in entries {
            let entry = entry.map_err(|_| {
                unavailable("subprocess scratch directory entry cannot be inspected")
            })?;
            let file_type = entry
                .file_type()
                .map_err(|_| unavailable("subprocess scratch directory entry type unreadable"))?;
            if file_type.is_symlink() {
                return Err(unavailable(
                    "subprocess scratch directory must not contain symbolic links",
                ));
            }
            if file_type.is_dir() {
                let (sub_bytes, sub_files) = walk(&entry.path(), depth + 1)?;
                total_bytes = total_bytes.saturating_add(sub_bytes);
                total_files = total_files.saturating_add(sub_files);
            } else {
                let metadata = entry
                    .metadata()
                    .map_err(|_| unavailable("subprocess scratch file metadata unreadable"))?;
                total_bytes = total_bytes.saturating_add(metadata.len());
                total_files = total_files.saturating_add(1);
            }
        }
        Ok((total_bytes, total_files))
    }

    let root_meta = fs::symlink_metadata(root)
        .map_err(|_| unavailable("subprocess scratch root directory is missing"))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(unavailable(
            "subprocess scratch root must be a real directory",
        ));
    }
    walk(root, 0)
}

impl SubprocessScratchBudget {
    pub fn execute_command(
        &self,
        command: &mut std::process::Command,
        scratch_dir: &Path,
    ) -> Result<SubprocessScratchOutcome, NativeGisError> {
        self.execute_command_cancellable(command, scratch_dir, None)
    }

    pub fn execute_command_cancellable(
        &self,
        command: &mut std::process::Command,
        scratch_dir: &Path,
        cancel_flag: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<SubprocessScratchOutcome, NativeGisError> {
        if cancel_flag.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst)) {
            return Err(unavailable(
                "E_COMPONENT_INSTALL_CANCELLED: 用户已取消组件安装",
            ));
        }
        let _ = measure_directory_usage(scratch_dir)?;
        apply_no_window(command);
        command
            .env("CPL_TMPDIR", scratch_dir)
            .env("TMPDIR", scratch_dir)
            .env("TMP", scratch_dir)
            .env("TEMP", scratch_dir)
            .env("PROJ_NETWORK", "OFF")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mut child = command
            .spawn()
            .map_err(|error| unavailable(format!("failed to spawn GIS subprocess: {error}")))?;

        let stdout_handle = child.stdout.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
                buf
            })
        });
        let stderr_handle = child.stderr.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
                buf
            })
        });

        let started = std::time::Instant::now();
        let mut peak_bytes = 0u64;
        let mut peak_files = 0usize;

        let status = loop {
            if cancel_flag.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst)) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(unavailable(
                    "E_COMPONENT_INSTALL_CANCELLED: 用户已取消组件安装",
                ));
            }
            let (used_bytes, used_files) = match measure_directory_usage(scratch_dir) {
                Ok(usage) => usage,
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err);
                }
            };
            peak_bytes = peak_bytes.max(used_bytes);
            peak_files = peak_files.max(used_files);

            if used_bytes > self.max_scratch_bytes {
                let _ = child.kill();
                let _ = child.wait();
                return Err(unavailable(format!(
                    "subprocess scratch byte quota exceeded ({used_bytes} > {})",
                    self.max_scratch_bytes
                )));
            }
            if used_files > self.max_scratch_files {
                let _ = child.kill();
                let _ = child.wait();
                return Err(unavailable(format!(
                    "subprocess scratch file count quota exceeded ({used_files} > {})",
                    self.max_scratch_files
                )));
            }
            if started.elapsed() > self.timeout {
                let _ = child.kill();
                let _ = child.wait();
                return Err(unavailable(format!(
                    "subprocess exceeded wall-time budget ({:?})",
                    self.timeout
                )));
            }

            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(self.poll_interval),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(unavailable(format!(
                        "failed to poll GIS subprocess status: {error}"
                    )));
                }
            }
        };

        let (final_bytes, final_files) = measure_directory_usage(scratch_dir)?;
        peak_bytes = peak_bytes.max(final_bytes);
        peak_files = peak_files.max(final_files);
        if peak_bytes > self.max_scratch_bytes {
            return Err(unavailable(format!(
                "subprocess scratch byte quota exceeded ({peak_bytes} > {})",
                self.max_scratch_bytes
            )));
        }
        if peak_files > self.max_scratch_files {
            return Err(unavailable(format!(
                "subprocess scratch file count quota exceeded ({peak_files} > {})",
                self.max_scratch_files
            )));
        }

        let stdout = stdout_handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let stderr = stderr_handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();

        Ok(SubprocessScratchOutcome {
            status_code: status.code(),
            stdout,
            stderr,
            peak_scratch_bytes: peak_bytes,
            peak_scratch_files: peak_files,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        measure_directory_usage, validate_manifest, validate_manifest_for_proj,
        NativeGisRuntimeManifest, RuntimeFileManifest, SubprocessScratchBudget,
    };
    use crate::NativeGisErrorCode;
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::time::Duration;

    fn manifest(drivers: Vec<String>) -> NativeGisRuntimeManifest {
        NativeGisRuntimeManifest {
            schema_version: 1,
            runtime_id: "test-native-gis".to_owned(),
            gdal_version: "3.10.3".to_owned(),
            proj_version: "9.5.1".to_owned(),
            gdal_library: "bin/gdal.dll".to_owned(),
            proj_library: "bin/proj.dll".to_owned(),
            proj_data_dir: "share/proj".to_owned(),
            gdal_data_dir: "share/gdal".to_owned(),
            proj_network: "disabled".to_owned(),
            drivers,
            files: Vec::new(),
        }
    }

    #[test]
    fn runtime_rejects_unbounded_driver_before_loading_any_dll() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-gis-manifest-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("share/proj")).expect("test directory");
        fs::create_dir_all(root.join("share/gdal")).expect("test directory");
        fs::write(root.join("share/proj/proj.db"), b"fixture").expect("proj fixture");
        let error = validate_manifest(
            &root,
            &manifest(vec!["GTiff".to_owned(), "PostgreSQL".to_owned()]),
        )
        .expect_err("unbounded driver must fail closed");
        assert_eq!(error.code(), NativeGisErrorCode::GisDriverUnavailable);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn runtime_rejects_rust_owned_vector_driver_from_native_manifest() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-gis-raster-driver-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("share/proj")).expect("test directory");
        fs::create_dir_all(root.join("share/gdal")).expect("test directory");
        fs::write(root.join("share/proj/proj.db"), b"fixture").expect("proj fixture");
        let error = validate_manifest(
            &root,
            &manifest(vec!["GTiff".to_owned(), "ESRI Shapefile".to_owned()]),
        )
        .expect_err("vector driver must remain outside the native raster contract");
        assert_eq!(error.code(), NativeGisErrorCode::GisDriverUnavailable);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn runtime_requires_both_bounded_raster_drivers() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-gis-driver-completeness-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("share/proj")).expect("test directory");
        fs::create_dir_all(root.join("share/gdal")).expect("test directory");
        fs::write(root.join("share/proj/proj.db"), b"fixture").expect("proj fixture");
        let error = validate_manifest(&root, &manifest(vec!["GTiff".to_owned()]))
            .expect_err("the product runtime must advertise both bounded raster drivers");
        assert_eq!(error.code(), NativeGisErrorCode::GisDriverUnavailable);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn runtime_rejects_an_unlisted_file_from_the_product_closure() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-gis-manifest-files-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("share/proj")).expect("test directory");
        fs::create_dir_all(root.join("share/gdal")).expect("test directory");
        fs::write(root.join("share/proj/proj.db"), b"fixture").expect("proj fixture");
        fs::write(root.join("unexpected.dll"), b"not in the closure").expect("extra file");
        let error = validate_manifest(
            &root,
            &manifest(vec!["GTiff".to_owned(), "ENVI".to_owned()]),
        )
        .expect_err("unlisted runtime files must fail closed");
        assert_eq!(error.code(), NativeGisErrorCode::GisEngineUnavailable);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn proj_runtime_validation_does_not_require_gdal_drivers_or_data() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-proj-only-manifest-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("share/proj")).expect("PROJ test directory");
        let proj_db = b"proj-only-fixture";
        fs::write(root.join("share/proj/proj.db"), proj_db).expect("PROJ fixture");
        let mut digest = Sha256::new();
        digest.update(proj_db);
        let mut runtime = manifest(vec!["PostgreSQL".to_owned()]);
        runtime.gdal_data_dir = "share/missing-gdal".to_owned();
        runtime.files = vec![RuntimeFileManifest {
            relative_path: "share/proj/proj.db".to_owned(),
            bytes: proj_db.len() as u64,
            sha256: format!("{:x}", digest.finalize()),
        }];

        validate_manifest_for_proj(&root, &runtime)
            .expect("PROJ-only coordinate conversion must not require GDAL capabilities");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn proj_runtime_validation_ignores_unlisted_gdal_data_entries() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-proj-only-gdal-skip-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("share/proj")).expect("PROJ test directory");
        fs::create_dir_all(root.join("share/gdal")).expect("GDAL test directory");
        let proj_db = b"proj-only-fixture";
        fs::write(root.join("share/proj/proj.db"), proj_db).expect("PROJ fixture");
        fs::write(root.join("share/gdal/unlisted.txt"), b"ignored").expect("GDAL fixture");
        let mut digest = Sha256::new();
        digest.update(proj_db);
        let mut runtime = manifest(vec!["PostgreSQL".to_owned()]);
        runtime.files = vec![RuntimeFileManifest {
            relative_path: "share/proj/proj.db".to_owned(),
            bytes: proj_db.len() as u64,
            sha256: format!("{:x}", digest.finalize()),
        }];

        validate_manifest_for_proj(&root, &runtime)
            .expect("PROJ-only validation must not traverse GDAL data");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn proj_runtime_validation_rejects_gdal_proj_path_overlap() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-proj-only-overlap-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("share/proj")).expect("PROJ test directory");
        fs::write(root.join("share/proj/proj.db"), b"fixture").expect("PROJ fixture");
        let mut runtime = manifest(vec!["GTiff".to_owned(), "ENVI".to_owned()]);
        runtime.gdal_data_dir = "share".to_owned();

        let error = validate_manifest_for_proj(&root, &runtime)
            .expect_err("GDAL-only filters must never exclude PROJ payloads");
        assert_eq!(error.code(), NativeGisErrorCode::GisEngineUnavailable);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn proj_runtime_validation_rejects_all_skipped_root_overlaps() {
        let cases = [
            (
                "vertical-grids/proj.dll",
                "vertical-grids",
                "bin/gdal.dll",
                "share/gdal",
                "vertical-grids/proj.db",
            ),
            (
                "share/proj.dll",
                "share/proj",
                "share",
                "share/gdal",
                "share/proj/proj.db",
            ),
            (
                "bin/proj.dll",
                "share/proj",
                "bin/gdal.dll",
                "share/proj/gdal",
                "share/proj/proj.db",
            ),
        ];
        for (index, (proj_library, proj_data_dir, gdal_library, gdal_data_dir, db_path)) in
            cases.into_iter().enumerate()
        {
            let root = std::env::temp_dir().join(format!(
                "insar-studio-proj-only-skipped-overlap-test-{}-{}",
                std::process::id(),
                index
            ));
            let _ = fs::remove_dir_all(&root);
            let db = root.join(db_path);
            fs::create_dir_all(db.parent().expect("database parent")).expect("test directory");
            fs::write(&db, b"fixture").expect("PROJ fixture");
            let mut runtime = manifest(vec!["GTiff".to_owned(), "ENVI".to_owned()]);
            runtime.proj_library = proj_library.to_owned();
            runtime.proj_data_dir = proj_data_dir.to_owned();
            runtime.gdal_library = gdal_library.to_owned();
            runtime.gdal_data_dir = gdal_data_dir.to_owned();

            let error = validate_manifest_for_proj(&root, &runtime)
                .expect_err("skipped roots must never hide PROJ payloads");
            assert_eq!(error.code(), NativeGisErrorCode::GisEngineUnavailable);
            let _ = fs::remove_dir_all(root);
        }
    }

    #[cfg(unix)]
    #[test]
    fn proj_runtime_validation_does_not_collapse_unix_backslash_filenames() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-proj-only-backslash-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("share/proj")).expect("PROJ test directory");
        fs::write(root.join("share/proj/proj.db"), b"real").expect("real PROJ fixture");
        let literal_path = r"share\proj\proj.db";
        let literal = root.join(literal_path);
        fs::write(&literal, b"literal").expect("literal backslash fixture");
        let mut digest = Sha256::new();
        digest.update(b"literal");
        let mut runtime = manifest(vec!["GTiff".to_owned(), "ENVI".to_owned()]);
        runtime.files = vec![RuntimeFileManifest {
            relative_path: literal_path.to_owned(),
            bytes: 7,
            sha256: format!("{:x}", digest.finalize()),
        }];

        let error = validate_manifest_for_proj(&root, &runtime)
            .expect_err("distinct Unix filenames must not collapse into one closure key");
        assert_eq!(error.code(), NativeGisErrorCode::GisEngineUnavailable);
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[test]
    fn runtime_path_keys_preserve_case_for_closure_identity() {
        assert_ne!(
            super::runtime_path_key("Share/Proj.dll"),
            super::runtime_path_key("share/proj.dll")
        );
    }

    #[test]
    fn base_runtime_validation_does_not_read_vertical_grid_payloads() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-gis-capability-specific-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("share/proj")).expect("PROJ test directory");
        fs::create_dir_all(root.join("share/gdal")).expect("GDAL test directory");
        let proj_db = b"base-runtime-fixture";
        fs::write(root.join("share/proj/proj.db"), proj_db).expect("PROJ fixture");
        let mut digest = Sha256::new();
        digest.update(proj_db);
        let mut runtime = manifest(vec!["GTiff".to_owned(), "ENVI".to_owned()]);
        runtime.files = vec![
            RuntimeFileManifest {
                relative_path: "share/proj/proj.db".to_owned(),
                bytes: proj_db.len() as u64,
                sha256: format!("{:x}", digest.finalize()),
            },
            RuntimeFileManifest {
                relative_path: "vertical-grids/egm96/grid.tif".to_owned(),
                bytes: 2_710_815,
                sha256: "0".repeat(64),
            },
            RuntimeFileManifest {
                relative_path: "vertical-grids/egm2008/grid.tif".to_owned(),
                bytes: 80_585_622,
                sha256: "0".repeat(64),
            },
        ];

        validate_manifest(&root, &runtime)
            .expect("base runtime verification must defer both vertical-grid payloads");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn subprocess_scratch_budget_enforces_byte_and_file_quotas() {
        let scratch = std::env::temp_dir().join(format!(
            "insar-studio-gis-scratch-budget-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir_all(&scratch).expect("scratch dir");
        fs::write(scratch.join("a.tmp"), vec![0u8; 128]).expect("scratch file a");
        fs::write(scratch.join("b.tmp"), vec![0u8; 256]).expect("scratch file b");

        let (bytes, files) = measure_directory_usage(&scratch).expect("directory usage");
        assert_eq!(bytes, 384);
        assert_eq!(files, 2);

        let tight_budget = SubprocessScratchBudget {
            max_scratch_bytes: 200,
            max_scratch_files: 10,
            timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(10),
        };
        #[cfg(unix)]
        let mut cmd = {
            let mut c = std::process::Command::new("sh");
            c.arg("-c").arg("printf ok");
            c
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut c = std::process::Command::new("cmd");
            c.arg("/C").arg("echo ok");
            c
        };
        let err = tight_budget
            .execute_command(&mut cmd, &scratch)
            .expect_err("scratch usage exceeding byte quota must fail closed");
        assert_eq!(err.code(), NativeGisErrorCode::GisEngineUnavailable);
        let _ = fs::remove_dir_all(scratch);
    }

    #[test]
    fn apply_no_window_allows_silent_command_execution_and_captures_stdout() {
        let scratch = std::env::temp_dir().join(format!(
            "insar-studio-gis-no-window-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir_all(&scratch).expect("scratch dir");

        let budget = SubprocessScratchBudget {
            max_scratch_bytes: 1024 * 1024,
            max_scratch_files: 64,
            timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(10),
        };
        #[cfg(unix)]
        let mut cmd = {
            let mut c = std::process::Command::new("sh");
            c.arg("-c").arg("printf silent_ok");
            c
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut c = std::process::Command::new("cmd");
            c.arg("/C").arg("echo silent_ok");
            c
        };
        let outcome = budget
            .execute_command(&mut cmd, &scratch)
            .expect("silent subprocess must succeed and capture stdout");
        assert_eq!(outcome.status_code, Some(0));
        assert!(String::from_utf8_lossy(&outcome.stdout).contains("silent_ok"));
        let _ = fs::remove_dir_all(scratch);
    }

    #[test]
    fn core_pinned_gdal_options_pins_isolation_keys_and_macos_ca_bundle() {
        let opts = super::core_pinned_gdal_options();
        assert!(opts.contains(&("PROJ_NETWORK", "OFF")));
        assert!(opts.contains(&("CPL_CURL_VERBOSE", "NO")));
        assert!(opts.contains(&("GDAL_DRIVER_PATH", "")));
        #[cfg(target_os = "macos")]
        assert!(opts.contains(&("CURL_CA_BUNDLE", super::MACOS_SYSTEM_CA_BUNDLE)));
    }

    #[test]
    fn required_extended_gis_drivers_covers_all_eostage_drivers() {
        for expected in [
            "GTiff",
            "COG",
            "ENVI",
            "VRT",
            "MEM",
            "JP2OpenJPEG",
            "HFA",
            "PNG",
            "JPEG",
            "GeoJSON",
            "ESRI Shapefile",
            "KML",
        ] {
            assert!(
                super::REQUIRED_EXTENDED_GIS_DRIVERS.contains(&expected),
                "missing required extended driver: {expected}"
            );
        }
    }

    #[test]
    fn sanitized_loader_failure_classifies_macos_dyld_reasons_without_leaking_paths() {
        let sig = super::classify_loader_failure(
            "GDAL",
            "dlopen(/Users/alice/secret/libgdal.dylib, 0x0001): code signature in (/Users/alice/secret/libgdal.dylib) not valid for use in process: mapping process and mapped file (non-platform) have different Team IDs",
        );
        assert!(sig.contains("Team ID") || sig.contains("签名"));
        assert!(!sig.contains("/Users/alice"));

        let quar = super::classify_loader_failure(
            "GDAL",
            "dlopen(/Users/alice/libgdal.dylib): blocked by com.apple.quarantine",
        );
        assert!(quar.contains("quarantine") || quar.contains("隔离"));
        assert!(!quar.contains("/Users/alice"));

        let osver = super::classify_loader_failure(
            "PROJ",
            "dlopen(/Users/alice/libproj.dylib): tried: '/Users/alice/libproj.dylib' (mach-o file, but is built for macOS 14.0)",
        );
        assert!(osver.contains("macOS 12.0"));
        assert!(!osver.contains("/Users/alice"));

        let missing = super::classify_loader_failure(
            "GDAL",
            "Library not loaded: /opt/homebrew/opt/simdjson/lib/libsimdjson.36.dylib",
        );
        assert!(missing.contains("libsimdjson.36.dylib"));
        assert!(!missing.contains("/opt/homebrew"));
    }

    #[test]
    fn loaded_library_cache_state_detects_hot_swap_by_manifest_sha_or_file_identity() {
        let id_a = Some(super::FileIdentity {
            primary: 1,
            secondary: 100,
        });
        let id_b = Some(super::FileIdentity {
            primary: 1,
            secondary: 200,
        });
        let id_p = Some(super::FileIdentity {
            primary: 1,
            secondary: 300,
        });

        assert_eq!(
            super::evaluate_loaded_library_cache_state("aaa", "aaa", (id_a, id_p), (id_a, id_p)),
            super::CacheMatchState::Match
        );
        assert_eq!(
            super::evaluate_loaded_library_cache_state("aaa", "bbb", (id_a, id_p), (id_a, id_p)),
            super::CacheMatchState::HotSwappedNeedsRestart
        );
        assert_eq!(
            super::evaluate_loaded_library_cache_state("aaa", "aaa", (id_a, id_p), (id_b, id_p)),
            super::CacheMatchState::HotSwappedNeedsRestart
        );
        assert_eq!(
            super::evaluate_loaded_library_cache_state("", "", (id_a, id_p), (id_b, id_p)),
            super::CacheMatchState::HotSwappedNeedsRestart
        );
    }

    #[test]
    fn probe_runtime_capabilities_fails_closed_on_missing_or_invalid_runtime() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-gis-probe-fail-closed-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("share/proj")).expect("proj dir");
        fs::create_dir_all(root.join("share/gdal")).expect("gdal dir");
        let err = super::probe_runtime_capabilities(
            &root,
            &manifest(vec!["GTiff".to_owned(), "ENVI".to_owned()]),
            true,
        )
        .expect_err("probe must fail closed when proj.db and libraries are missing");
        assert!(!err.is_empty());
        let _ = fs::remove_dir_all(root);
    }
}
