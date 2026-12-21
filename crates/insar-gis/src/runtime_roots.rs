//! Shared runtime-root resolution for the desktop host and the GIS engine.
//!
//! Both application component inspection and `NativeGisEngine` /
//! `LazyNativeGisEngine` discovery resolve through [`RuntimeRootInputs`], so
//! the "current root has any component" gate, non-legacy precedence, and
//! read-only legacy fallback cannot diverge. A legacy brand root is only ever
//! read after full manifest/payload closure validation: it is never returned
//! as a writable root and is never an install/uninstall target.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// Brand folders under the user's home directory that earlier releases used as
/// the runtime product root (`<home>/<brand>/runtime/...`), newest brand first.
pub const LEGACY_HOME_RUNTIME_BRANDS: &[&str] =
    &["EOStage", "ScenePort", "InSAR Studio", "insar-studio"];

/// Earlier brand folders beside the current app-data root
/// (`<app_data_base>/<brand>/runtime/...`), newest brand first.
pub const LEGACY_APPDATA_RUNTIME_BRANDS: &[&str] = &["ScenePort", "InSAR Studio", "insar-studio"];

/// The single component-presence predicate shared by every discovery stack.
/// An empty `runtime/` directory is NOT treated as an installed component.
pub fn has_any_runtime_component(root: &Path) -> bool {
    root.join("components-manifest.json").is_file()
        || [
            "gis",
            "vertical-grids",
            "compat-worker",
            "whitebox-cli",
            "duckdb-cli",
            "rustgis-cli",
        ]
        .iter()
        .any(|name| root.join("runtime").join(name).is_dir())
}

/// Injectable discovery inputs; production builds them from the process.
#[derive(Clone, Debug, Default)]
pub struct RuntimeRootInputs {
    pub env_override: Option<PathBuf>,
    pub executable: Option<PathBuf>,
    pub current_dir: Option<PathBuf>,
    /// Current per-user runtime root: the only writable default.
    pub user_root: PathBuf,
    /// Candidate legacy brand roots, read-only, newest brand first.
    pub legacy_roots: Vec<PathBuf>,
}

impl RuntimeRootInputs {
    pub fn from_process() -> Self {
        #[cfg(windows)]
        let home = std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
            .map(PathBuf::from);
        #[cfg(not(windows))]
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let user_root = super::default_user_runtime_root();
        let legacy_roots = default_legacy_runtime_roots(&user_root, home.as_deref());
        Self {
            env_override: std::env::var_os("INSAR_GIS_RUNTIME_ROOT")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            executable: std::env::current_exe().ok(),
            current_dir: std::env::current_dir().ok(),
            user_root,
            legacy_roots,
        }
    }

    /// Whether `path` is canonically a legacy root or inside one.
    /// Fails closed when `path` itself cannot be resolved (e.g. relative tail
    /// with `..`, dangling symlink, or inaccessible ancestor).
    pub fn is_legacy_path(&self, path: &Path) -> bool {
        let Some(canon_path) = resolve_lossless(path) else {
            return true;
        };
        self.legacy_roots.iter().any(|legacy| {
            let legacy_resolved = resolve_lossless(legacy);
            let legacy_ref = legacy_resolved.as_deref().unwrap_or(legacy);
            path_starts_with_platform(&canon_path, legacy_ref)
        })
    }

    /// Explicit `INSAR_GIS_RUNTIME_ROOT` only when it does not resolve to a
    /// legacy brand root.
    pub fn non_legacy_env_override(&self) -> Option<&Path> {
        self.env_override
            .as_deref()
            .filter(|path| !self.is_legacy_path(path))
    }

    /// Normalized product root from a non-legacy `INSAR_GIS_RUNTIME_ROOT`
    /// override, matching historical `application::discover_runtime_root`
    /// semantics while blocking legacy overrides.
    pub fn env_product_root(&self) -> Option<PathBuf> {
        let env = self.non_legacy_env_override()?;
        if env.file_name() == Some(OsStr::new("gis"))
            && env.parent().and_then(Path::file_name) == Some(OsStr::new("runtime"))
        {
            if let Some(product) = env.parent().and_then(Path::parent) {
                if !self.is_legacy_path(product) && has_any_runtime_component(product) {
                    return Some(product.to_path_buf());
                }
            }
        }
        if has_any_runtime_component(env) || env.join("manifest.json").is_file() {
            return Some(env.to_path_buf());
        }
        None
    }

    /// Non-legacy `exe` and `cwd` ancestor anchor roots (`depth` levels;
    /// optionally checking `Resources` before each ancestor).
    pub fn non_legacy_ancestors(&self, depth: usize, include_resources: bool) -> Vec<PathBuf> {
        let mut anchors = Vec::new();
        let exe_dir = self.executable.as_deref().and_then(Path::parent);
        for base in [exe_dir, self.current_dir.as_deref()].into_iter().flatten() {
            for ancestor in base.ancestors().take(depth) {
                if include_resources {
                    let res = ancestor.join("Resources");
                    if !self.is_legacy_path(&res) {
                        push_unique(&mut anchors, res);
                    }
                }
                if !self.is_legacy_path(ancestor) {
                    push_unique(&mut anchors, ancestor.to_path_buf());
                }
            }
        }
        anchors
    }

    fn has_non_legacy_external_component(&self) -> bool {
        if let Some(env) = self.non_legacy_env_override() {
            if env.join("manifest.json").is_file()
                || has_any_runtime_component(env)
                || self
                    .env_product_root()
                    .is_some_and(|p| has_any_runtime_component(&p))
            {
                return true;
            }
        }
        self.non_legacy_ancestors(7, true)
            .iter()
            .any(|anchor| has_any_runtime_component(anchor))
    }

    /// Whether `self.user_root` is unresolvable or overlaps any legacy root
    /// (or vice versa). Single source of truth for fail-closed alias semantics
    /// shared across application inspect, GIS engine, geodata tools, and writes.
    pub fn user_root_aliases_legacy(&self) -> bool {
        self.writable_user_root().is_err()
    }

    /// Verify that an arbitrary mutation target is canonically resolvable and
    /// does not overlap any legacy root in either direction (fail-closed).
    pub fn ensure_writable_target_not_legacy(&self, target: &Path) -> Result<PathBuf, String> {
        let Some(canon_target) = resolve_lossless(target) else {
            return Err(format!(
                "RUNTIME_ROOT_UNRESOLVABLE: 当前组件目录 {} 无法解析为规范路径，拒绝写入",
                target.display()
            ));
        };
        for legacy in &self.legacy_roots {
            let Some(canon_legacy) = resolve_lossless(legacy) else {
                return Err(format!(
                    "RUNTIME_ROOT_LEGACY_UNRESOLVABLE: 旧版本只读目录 {} 无法解析为规范路径，拒绝写入",
                    legacy.display()
                ));
            };
            if path_starts_with_platform(&canon_target, &canon_legacy)
                || path_starts_with_platform(&canon_legacy, &canon_target)
            {
                return Err(format!(
                    "RUNTIME_ROOT_LEGACY_ALIAS: 当前组件目录 {} 与旧版本只读目录 {} 重叠，拒绝写入",
                    canon_target.display(),
                    canon_legacy.display()
                ));
            }
        }
        Ok(canon_target)
    }

    /// All legacy roots that pass full closure validation, in precedence order.
    pub fn validated_legacy_roots(&self) -> Vec<PathBuf> {
        self.legacy_roots
            .iter()
            .filter(|root| validate_legacy_runtime_root(root).is_ok())
            .cloned()
            .collect()
    }

    /// The validated read-only legacy root, selected ONLY when the current
    /// user root is not aliased, has zero runtime components, and every
    /// non-legacy anchor has zero runtime components.
    pub fn readonly_legacy_root(&self) -> Option<PathBuf> {
        if self.user_root_aliases_legacy()
            || has_any_runtime_component(&self.user_root)
            || self.has_non_legacy_external_component()
        {
            return None;
        }
        self.legacy_roots
            .iter()
            .find(|root| validate_legacy_runtime_root(root).is_ok())
            .cloned()
    }

    /// Secondary read-only component root for inspection beside an empty dev
    /// anchor: validated legacy root when selected, else non-aliased user root.
    pub fn readonly_component_root(&self) -> Option<PathBuf> {
        if self.user_root_aliases_legacy() {
            return None;
        }
        self.readonly_legacy_root()
            .or_else(|| Some(self.user_root.clone()))
    }

    /// Canonical current user root as a write target, or `Err` when it cannot
    /// be resolved or overlaps any legacy root in either direction (fail-closed).
    pub fn writable_user_root(&self) -> Result<PathBuf, String> {
        self.ensure_writable_target_not_legacy(&self.user_root)
    }

    /// Shared GIS + vertical-grid root discovery for `NativeGisEngine` and
    /// `LazyNativeGisEngine`. Preserves non-legacy env/exe/user precedence,
    /// rejects legacy env/exe overrides, full-validates AND loadability-probes
    /// every selected GIS root, and falls back to a validated whole-root legacy
    /// install only when current and non-legacy anchors have zero components.
    pub fn discover_gis_product_roots(&self) -> Option<(PathBuf, PathBuf)> {
        self.discover_gis_product_roots_with_probe(probe_gis_runtime_libraries)
    }

    /// Variant of [`Self::discover_gis_product_roots`] accepting an explicit
    /// dynamic-library loadability probe (used by manifest-closure tests that
    /// exercise synthetic stub payloads).
    pub fn discover_gis_product_roots_with_probe<F>(
        &self,
        mut load_probe: F,
    ) -> Option<(PathBuf, PathBuf)>
    where
        F: FnMut(&Path, &super::NativeGisRuntimeIdentity) -> Result<(), String>,
    {
        let mut gis_candidates = Vec::new();
        let mut grid_candidates = Vec::new();
        let push_product = |gis: &mut Vec<PathBuf>, grids: &mut Vec<PathBuf>, root: &Path| {
            if !self.is_legacy_path(root) {
                push_unique(gis, root.join("runtime/gis"));
                push_unique(grids, root.join("runtime/vertical-grids"));
                push_unique(grids, root.join("runtime/gis/vertical-grids"));
            }
        };

        if let Some(env_path) = self.non_legacy_env_override() {
            if env_path.file_name() == Some(OsStr::new("gis")) {
                push_unique(&mut gis_candidates, env_path.to_path_buf());
                if let Some(parent) = env_path.parent() {
                    push_unique(&mut grid_candidates, parent.join("vertical-grids"));
                }
                push_unique(&mut grid_candidates, env_path.join("vertical-grids"));
            } else {
                push_product(&mut gis_candidates, &mut grid_candidates, env_path);
                push_unique(&mut gis_candidates, env_path.to_path_buf());
                push_unique(&mut grid_candidates, env_path.join("vertical-grids"));
            }
        }

        if let Some(exe_path) = self.executable.as_deref() {
            if let Some((exe_gis, exe_grids)) =
                super::discovered_product_roots_for_executable(exe_path)
            {
                if !self.is_legacy_path(&exe_gis) {
                    push_unique(&mut gis_candidates, exe_gis);
                }
                if !self.is_legacy_path(&exe_grids) {
                    push_unique(&mut grid_candidates, exe_grids);
                }
            }
            if let Some(product_root) = exe_path.parent() {
                if !self.is_legacy_path(product_root) {
                    push_unique(
                        &mut grid_candidates,
                        product_root.join("runtime/vertical-grids"),
                    );
                    push_unique(
                        &mut grid_candidates,
                        product_root.join("runtime/gis/vertical-grids"),
                    );
                }
                if product_root.file_name() == Some(OsStr::new("MacOS")) {
                    if let Some(contents) = product_root.parent() {
                        push_product(
                            &mut gis_candidates,
                            &mut grid_candidates,
                            &contents.join("Resources"),
                        );
                    }
                }
            }
        }

        if !self.user_root_aliases_legacy() {
            push_product(&mut gis_candidates, &mut grid_candidates, &self.user_root);
        }

        for candidate_gis in gis_candidates
            .iter()
            .filter(|dir| dir.join("manifest.json").is_file())
        {
            let Ok(identity) = validate_gis_runtime_dir(candidate_gis) else {
                continue;
            };
            if load_probe(candidate_gis, &identity).is_err() {
                continue;
            }
            if let Ok(selected_grid_root) =
                validate_and_select_grid_root(candidate_gis, &grid_candidates)
            {
                return Some((candidate_gis.clone(), selected_grid_root));
            }
        }

        if let Some(legacy_root) = self.readonly_legacy_root() {
            let legacy_gis = legacy_root.join("runtime/gis");
            if legacy_gis.join("manifest.json").is_file() {
                if let Ok(identity) = validate_gis_runtime_dir(&legacy_gis) {
                    if load_probe(&legacy_gis, &identity).is_ok() {
                        let legacy_grids = super::vertical_grid_root_for_runtime(&legacy_gis);
                        return Some((legacy_gis, legacy_grids));
                    }
                }
            }
        }

        None
    }
}

/// True when `grid_dir` has no `manifest.json` and contains only empty
/// subdirectories or benign OS metadata files (`.DS_Store`, `Thumbs.db`,
/// `desktop.ini`, AppleDouble `._*`). Prevents leftover Finder detritus after
/// uninstalling the last optional grid from locking out a valid bundled
/// `runtime/gis/vertical-grids` directory.
pub fn is_empty_or_benign_grid_shell(grid_dir: &Path) -> bool {
    fn visit(dir: &Path) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return false;
            };
            let Ok(ft) = entry.file_type() else {
                return false;
            };
            if ft.is_symlink() {
                return false;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if ft.is_dir() {
                if !visit(&entry.path()) {
                    return false;
                }
            } else if ft.is_file() {
                if !is_benign_os_metadata_file(&name_str) {
                    return false;
                }
            } else {
                return false;
            }
        }
        true
    }

    if !grid_dir.is_dir() || grid_dir.join("manifest.json").exists() {
        return false;
    }
    visit(grid_dir)
}

pub fn is_benign_os_metadata_file(name: &str) -> bool {
    name == ".DS_Store"
        || name.starts_with("._")
        || name.eq_ignore_ascii_case("Thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
}

/// Validate adjacent vertical-grid directories for a selected GIS root and
/// return the highest-priority validated vertical-grid root. Any existing
/// non-shell adjacent (`sibling` or `child`) grid directory must pass
/// [`validate_vertical_grid_dir`] (fail closed on tampered payloads or
/// corrupt/missing manifests). Leftover empty/`.DS_Store`-only shell dirs are
/// skipped so uninstalling an optional grid never bricks a valid bundled
/// `runtime/gis/vertical-grids`.
pub fn validate_and_select_grid_root(
    selected_gis_root: &Path,
    extra_candidates: &[PathBuf],
) -> Result<PathBuf, String> {
    let sibling_grid = selected_gis_root.parent().map(|p| p.join("vertical-grids"));
    let child_grid = selected_gis_root.join("vertical-grids");

    let mut chosen: Option<PathBuf> = None;
    for adj in [sibling_grid.as_ref(), Some(&child_grid)]
        .into_iter()
        .flatten()
    {
        if adj.is_dir() && !is_empty_or_benign_grid_shell(adj) {
            validate_vertical_grid_dir(adj)?;
            if chosen.is_none() {
                chosen = Some(adj.clone());
            }
        }
    }
    if let Some(dir) = chosen {
        return Ok(dir);
    }

    for cand in extra_candidates {
        if cand.is_dir() && !is_empty_or_benign_grid_shell(cand) {
            validate_vertical_grid_dir(cand)?;
            return Ok(cand.clone());
        }
    }

    Ok(super::vertical_grid_root_for_runtime(selected_gis_root))
}

fn default_legacy_runtime_roots(user_root: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(h) = home {
        push_unique(&mut roots, h.join("EOStage"));
    }
    let app_base = user_root.parent();
    for brand in LEGACY_APPDATA_RUNTIME_BRANDS {
        if let Some(base) = app_base {
            push_unique(&mut roots, base.join(brand));
        }
        if let Some(h) = home {
            push_unique(&mut roots, h.join(brand));
        }
    }
    roots
}

fn push_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.iter().any(|existing| existing == &path) {
        list.push(path);
    }
}

/// Canonicalize the nearest existing ancestor and re-append the remainder, so
/// not-yet-created paths still resolve through symlinked parents. Fails closed
/// on dangling symlinks, relative paths without an existing root, or `..` in
/// nonexistent suffixes.
pub fn resolve_lossless(path: &Path) -> Option<PathBuf> {
    let mut rest = Vec::new();
    let mut cursor = Some(path);
    while let Some(current) = cursor {
        if let Ok(canonical) = std::fs::canonicalize(current) {
            return Some(
                rest.iter()
                    .rev()
                    .fold(canonical, |acc, part| acc.join(part)),
            );
        }
        if std::fs::symlink_metadata(current).is_ok_and(|m| m.file_type().is_symlink()) {
            return None;
        }
        rest.push(current.file_name()?.to_os_string());
        cursor = current.parent().filter(|p| !p.as_os_str().is_empty());
    }
    None
}

fn path_starts_with_platform(path: &Path, prefix: &Path) -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let mut p_it = path.components();
        for pre in prefix.components() {
            let Some(cur) = p_it.next() else {
                return false;
            };
            if cur != pre {
                match (cur.as_os_str().to_str(), pre.as_os_str().to_str()) {
                    (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => {}
                    _ => return false,
                }
            }
        }
        true
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        path.starts_with(prefix)
    }
}

/// Full manifest closure + host runtime-ID validation for a `runtime/gis`
/// directory. Shared by legacy-root validation and desktop component
/// inspection so readiness cannot disagree with engine validation.
pub fn validate_gis_runtime_dir(gis_dir: &Path) -> Result<super::NativeGisRuntimeIdentity, String> {
    let identity =
        super::NativeGisRuntimeIdentity::from_product_root(gis_dir).map_err(|e| e.to_string())?;
    if !runtime_id_matches_host(identity.runtime_id()) {
        return Err(format!(
            "runtime {} does not match host {}-{}",
            identity.runtime_id(),
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    }
    cached_validate(&VALIDATED_GIS, gis_dir, &[gis_dir.to_path_buf()], || {
        super::runtime::validate_manifest(gis_dir, identity.manifest()).map_err(|e| e.to_string())
    })
    .map(|()| identity)
}

/// Probe dynamic-library loadability (`gdal_library` then `proj_library`) for
/// an already manifest-validated `runtime/gis` directory. Never caches failures.
pub fn probe_gis_runtime_libraries(
    gis_dir: &Path,
    identity: &super::NativeGisRuntimeIdentity,
) -> Result<(), String> {
    super::runtime::probe_runtime_libraries(gis_dir, identity.manifest())
}

/// Probe PROJ-only dynamic-library loadability (`proj_library`) for an already
/// manifest-validated `runtime/gis` directory, without requiring GDAL to load.
/// Never caches failures.
pub fn probe_gis_runtime_proj_library(
    gis_dir: &Path,
    identity: &super::NativeGisRuntimeIdentity,
) -> Result<(), String> {
    super::runtime::probe_runtime_proj_library(gis_dir, identity.manifest())
}

/// Full manifest closure, host runtime-ID, AND live dynamic-library loadability
/// validation for a `runtime/gis` directory. Never caches loadability failures.
pub fn probe_gis_runtime_loadable(
    gis_dir: &Path,
) -> Result<super::NativeGisRuntimeIdentity, String> {
    let identity = validate_gis_runtime_dir(gis_dir)?;
    probe_gis_runtime_libraries(gis_dir, &identity)?;
    Ok(identity)
}

fn is_valid_tiff_header(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 4];
    if f.read_exact(&mut header).is_err() {
        return false;
    }
    header == [b'I', b'I', 42, 0] || header == [b'M', b'M', 0, 42]
}

/// Full manifest + payload + TIFF-header validation for a single vertical-grid
/// model inside `grid_dir`. Shared by desktop component inspection, engine
/// discovery, and legacy validation so all readiness paths agree.
pub fn validate_vertical_grid_model(grid_dir: &Path, model: &str) -> Result<(), String> {
    if !grid_dir.join("manifest.json").is_file() {
        return Err(format!("{} has no manifest.json", grid_dir.display()));
    }
    let registry = super::VerticalGridRegistry::load(grid_dir).map_err(|e| e.to_string())?;
    let Some(entry) = registry
        .entries()
        .find(|e| e.model.eq_ignore_ascii_case(model))
    else {
        return Err(format!(
            "vertical grid {model} is missing or not bundled in manifest.json"
        ));
    };
    match registry.readiness(model) {
        super::VerticalGridReadiness::Ready => {
            if !is_valid_tiff_header(&grid_dir.join(&entry.filename)) {
                return Err(format!(
                    "vertical grid {model} payload does not have a valid TIFF header"
                ));
            }
            Ok(())
        }
        super::VerticalGridReadiness::IdentityMismatch => Err(format!(
            "vertical grid {model} size or SHA-256 does not match manifest.json"
        )),
        super::VerticalGridReadiness::Missing => Err(format!(
            "vertical grid {model} is missing or not bundled in manifest.json"
        )),
    }
}

/// Full manifest + bundled payload + TIFF-header readiness check for a
/// vertical-grids dir.
pub fn validate_vertical_grid_dir(grid_dir: &Path) -> Result<(), String> {
    if !grid_dir.join("manifest.json").is_file() {
        return Err(format!("{} has no manifest.json", grid_dir.display()));
    }
    let registry = super::VerticalGridRegistry::load(grid_dir).map_err(|e| e.to_string())?;
    let bundled: Vec<_> = registry.entries().filter(|e| e.bundled).collect();
    if bundled.is_empty() {
        return Err(format!("{} declares no bundled grid", grid_dir.display()));
    }
    for entry in bundled {
        if registry.readiness(&entry.model) != super::VerticalGridReadiness::Ready {
            return Err(format!("vertical grid {} is not ready", entry.model));
        }
        if !is_valid_tiff_header(&grid_dir.join(&entry.filename)) {
            return Err(format!(
                "vertical grid {} payload does not have a valid TIFF header",
                entry.model
            ));
        }
    }
    Ok(())
}

/// Full closure check for a legacy root: unconditionally requires a valid
/// `runtime/gis` closure (exact file set, size, SHA-256, proj.db/data, host
/// runtime ID) and additionally validates every existing vertical-grid
/// directory's manifest and bundled payloads.
pub fn validate_legacy_runtime_root(root: &Path) -> Result<(), String> {
    let gis = root.join("runtime/gis");
    if !gis.is_dir() {
        return Err("legacy root is missing runtime/gis directory".into());
    }
    let grid_dirs = [
        root.join("runtime/vertical-grids"),
        gis.join("vertical-grids"),
    ];
    let watched: Vec<PathBuf> = std::iter::once(gis.clone())
        .chain(grid_dirs.iter().cloned())
        .filter(|d| d.is_dir())
        .collect();
    cached_validate(&VALIDATED_LEGACY, root, &watched, || {
        validate_gis_runtime_dir(&gis)?;
        for dir in grid_dirs.iter().filter(|d| d.is_dir()) {
            validate_vertical_grid_dir(dir)?;
        }
        Ok(())
    })
}

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct FileChangeToken {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    identity_hi: u64,
    identity_lo: u64,
}

#[cfg_attr(not(unix), allow(dead_code))]
const MAX_VALIDATION_CACHE_ENTRIES: usize = 32;
type Fingerprint = Vec<FileChangeToken>;
type ValidationCache = BTreeMap<PathBuf, (Fingerprint, Result<(), String>)>;
static VALIDATED_GIS: OnceLock<Mutex<ValidationCache>> = OnceLock::new();
static VALIDATED_LEGACY: OnceLock<Mutex<ValidationCache>> = OnceLock::new();

fn cached_validate(
    slot: &OnceLock<Mutex<ValidationCache>>,
    key_root: &Path,
    watched: &[PathBuf],
    validate: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    // Only Unix provides a stable kernel-maintained inode + ctime token via std
    // MetadataExt. On non-Unix targets (including Windows), bypass positive
    // caching so timestamp-preserving same-size replacements can never reuse a
    // stale validation result.
    #[cfg(not(unix))]
    {
        let _ = (slot, key_root, watched);
        validate()
    }

    #[cfg(unix)]
    {
        let fp_before = tree_fingerprint(watched);
        let key = resolve_lossless(key_root).unwrap_or_else(|| key_root.to_path_buf());
        let cache = slot.get_or_init(|| Mutex::new(BTreeMap::new()));
        if let Ok(guard) = cache.lock() {
            if let Some((cached, result)) = guard.get(&key) {
                if *cached == fp_before {
                    return result.clone();
                }
            }
        }
        let result = validate();
        let fp_after = tree_fingerprint(watched);
        if fp_before == fp_after {
            if let Ok(mut guard) = cache.lock() {
                if guard.len() >= MAX_VALIDATION_CACHE_ENTRIES && !guard.contains_key(&key) {
                    guard.clear();
                }
                guard.insert(key, (fp_after, result.clone()));
            }
        }
        result
    }
}

#[cfg(unix)]
fn tree_fingerprint(roots: &[PathBuf]) -> Fingerprint {
    use std::os::unix::fs::MetadataExt;
    let mut out = Vec::new();
    let mut stack = roots.to_vec();
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_dir() => stack.push(path),
                Ok(meta) => out.push(FileChangeToken {
                    path,
                    len: meta.len(),
                    modified: meta.modified().ok(),
                    identity_hi: meta.dev() ^ meta.ino().rotate_left(13),
                    identity_lo: (meta.ctime() as u64).rotate_left(17) ^ (meta.ctime_nsec() as u64),
                }),
                Err(_) => out.push(FileChangeToken {
                    path,
                    len: u64::MAX,
                    modified: None,
                    identity_hi: u64::MAX,
                    identity_lo: u64::MAX,
                }),
            }
        }
    }
    out.sort();
    out
}

/// Positive host evidence: the runtime ID's OS and architecture tokens must
/// name exactly the host OS and architecture; unknown IDs are rejected.
pub fn runtime_id_matches_host(runtime_id: &str) -> bool {
    const OS: &[(&str, &[&str])] = &[
        ("macos", &["macos", "darwin", "apple", "osx"]),
        ("windows", &["windows", "win64", "win32", "win"]),
        ("linux", &["linux"]),
    ];
    const ARCH: &[(&str, &[&str])] = &[
        ("aarch64", &["aarch64", "arm64"]),
        ("x86_64", &["x86_64", "amd64", "x64", "win64"]),
    ];
    let lower = runtime_id.to_ascii_lowercase();
    let pick = |table: &[(&'static str, &[&str])]| {
        let mut found: Vec<&'static str> = lower
            .split('-')
            .filter_map(|t| {
                table
                    .iter()
                    .find(|(_, al)| al.contains(&t))
                    .map(|(n, _)| *n)
            })
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    };
    pick(OS) == [std::env::consts::OS] && pick(ARCH) == [std::env::consts::ARCH]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LazyNativeGisEngine, NativeGisEngine};
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "eostage-runtime-roots-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create test root");
        dir
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        format!("{:x}", h.finalize())
    }

    fn host_runtime_id() -> String {
        format!(
            "insar-gis-runtime-1.0.0-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    }

    fn foreign_runtime_id() -> &'static str {
        if std::env::consts::OS == "windows" {
            "insar-gis-runtime-1.0.0-linux-aarch64"
        } else {
            "insar-gis-runtime-1.0.0-windows-x86_64"
        }
    }

    fn write_valid_gis_dir(product_root: &Path, runtime_id: &str) -> PathBuf {
        let gis = product_root.join("runtime/gis");
        let bin = gis.join("bin");
        let proj = gis.join("share/proj");
        let gdal = gis.join("share/gdal");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&proj).unwrap();
        fs::create_dir_all(&gdal).unwrap();

        let gdal_bytes = b"FAKE_GDAL_SHARED_LIB_PAYLOAD_BYTES";
        let proj_bytes = b"FAKE_PROJ_SHARED_LIB_PAYLOAD_BYTES";
        let proj_db_bytes = b"SQLite format 3\0PROJ_DB_FIXTURE";
        let gdal_data_bytes = b"GDAL_DATA_FIXTURE";

        fs::write(bin.join("libgdal.bin"), gdal_bytes).unwrap();
        fs::write(bin.join("libproj.bin"), proj_bytes).unwrap();
        fs::write(proj.join("proj.db"), proj_db_bytes).unwrap();
        fs::write(gdal.join("pcs.csv"), gdal_data_bytes).unwrap();

        let manifest = json!({
            "schema_version": 1,
            "runtime_id": runtime_id,
            "gdal_version": "3.10.0",
            "proj_version": "9.5.0",
            "gdal_library": "bin/libgdal.bin",
            "proj_library": "bin/libproj.bin",
            "gdal_data_dir": "share/gdal",
            "proj_data_dir": "share/proj",
            "drivers": ["GTiff", "ENVI"],
            "proj_network": "disabled",
            "files": [
                {
                    "relative_path": "bin/libgdal.bin",
                    "bytes": gdal_bytes.len(),
                    "sha256": sha256_hex(gdal_bytes)
                },
                {
                    "relative_path": "bin/libproj.bin",
                    "bytes": proj_bytes.len(),
                    "sha256": sha256_hex(proj_bytes)
                },
                {
                    "relative_path": "share/proj/proj.db",
                    "bytes": proj_db_bytes.len(),
                    "sha256": sha256_hex(proj_db_bytes)
                },
                {
                    "relative_path": "share/gdal/pcs.csv",
                    "bytes": gdal_data_bytes.len(),
                    "sha256": sha256_hex(gdal_data_bytes)
                }
            ]
        });
        fs::write(
            gis.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        gis
    }

    fn write_valid_grid_dir(product_root: &Path) -> PathBuf {
        let vg = product_root.join("runtime/vertical-grids");
        fs::create_dir_all(vg.join("egm96")).unwrap();
        let tif = b"II\x2a\x00\x08\x00\x00\x00EGM96_GRID_BYTES";
        fs::write(vg.join("egm96/us_nga_egm96_15.tif"), tif).unwrap();
        let manifest = json!([{
            "grid_id": "us_nga_egm96_15",
            "model": "EGM96",
            "vertical_crs": "EPSG:5773",
            "target_vertical_crs": "EPSG:5773",
            "source_horizontal_crs": "EPSG:4326",
            "source_vertical_crs": "EPSG:4979",
            "target_horizontal_crs": "EPSG:4326",
            "direction": "bidirectional",
            "filename": "egm96/us_nga_egm96_15.tif",
            "version": "1.0.0",
            "source": "test-fixture",
            "sha256": sha256_hex(tif),
            "expected_bytes": tif.len() as u64,
            "coverage": "global",
            "resolution": "15m",
            "license": "Public Domain",
            "bundled": true,
            "production_admitted": true,
            "applicable_transformations": ["WGS84_ELLIPSOIDAL_TO_EGM96"]
        }]);
        fs::write(
            vg.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        vg
    }

    #[test]
    fn empty_current_root_and_empty_runtime_dir_select_validated_legacy() {
        let base = temp_root("empty-current-legacy");
        let user_root = base.join("appdata/EOStage");
        let legacy_root = base.join("home/EOStage");
        fs::create_dir_all(user_root.join("runtime")).unwrap();
        let legacy_gis = write_valid_gis_dir(&legacy_root, &host_runtime_id());
        let legacy_grids = write_valid_grid_dir(&legacy_root);

        assert!(
            !has_any_runtime_component(&user_root),
            "empty runtime/ dir must not count as an installed component"
        );

        let inputs = RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };

        assert_eq!(inputs.readonly_legacy_root(), Some(legacy_root.clone()));
        let (gis, grids) = inputs
            .discover_gis_product_roots_with_probe(|_, _| Ok(()))
            .expect("legacy GIS and grids should be discovered");
        assert_eq!(gis, legacy_gis);
        assert_eq!(grids, legacy_grids);

        let lazy = LazyNativeGisEngine::discover_product_with_probe(&inputs, |_, _| Ok(()));
        assert!(lazy.is_discovered());
        assert_eq!(
            lazy.runtime_identity().map(|id| id.root()),
            Some(legacy_gis.as_path())
        );
        assert_eq!(lazy.vertical_grid_root(), Some(legacy_grids.as_path()));

        // With the REAL production loadability probe, fake dylib bytes are
        // rejected before LazyNativeGisEngine can report discovered.
        assert_eq!(inputs.discover_gis_product_roots(), None);
        assert!(!LazyNativeGisEngine::discover_product_with(&inputs).is_discovered());

        // Real NativeGisEngine::discover_product_with fails cleanly when
        // dynamic-library probing rejects the fake dylib bytes.
        let err = NativeGisEngine::discover_product_result_with(&inputs)
            .err()
            .expect("fake dylib bytes cannot dlopen");
        assert!(
            err.to_string()
                .contains("product-owned native GIS runtime is unavailable"),
            "NativeGisEngine must fail closed on unloadable runtime, got: {err}"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn current_root_with_any_component_suppresses_legacy_in_all_entry_points() {
        let base = temp_root("current-wins");
        let legacy_root = base.join("home/EOStage");
        write_valid_gis_dir(&legacy_root, &host_runtime_id());
        write_valid_grid_dir(&legacy_root);

        let component_markers: &[&str] = &[
            "components-manifest.json",
            "runtime/vertical-grids",
            "runtime/whitebox-cli",
            "runtime/duckdb-cli",
            "runtime/rustgis-cli",
            "runtime/compat-worker",
        ];

        for (idx, marker) in component_markers.iter().enumerate() {
            let user_root = base.join(format!("appdata-{idx}/EOStage"));
            let marker_path = user_root.join(marker);
            if marker.ends_with(".json") {
                fs::create_dir_all(&user_root).unwrap();
                fs::write(&marker_path, b"{}").unwrap();
            } else {
                fs::create_dir_all(&marker_path).unwrap();
            }
            assert!(has_any_runtime_component(&user_root), "marker {marker}");

            let inputs = RuntimeRootInputs {
                env_override: None,
                executable: Some(base.join("app/EOStage")),
                current_dir: Some(base.join("work")),
                user_root,
                legacy_roots: vec![legacy_root.clone()],
            };

            assert_eq!(
                inputs.readonly_legacy_root(),
                None,
                "legacy must be ignored when current has {marker}"
            );
            assert_eq!(
                inputs.discover_gis_product_roots(),
                None,
                "GIS discovery must ignore legacy when current has {marker}"
            );
            assert!(!LazyNativeGisEngine::discover_product_with(&inputs).is_discovered());
            assert!(!NativeGisEngine::discover_product_with(&inputs).is_available());
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupt_hash_missing_payload_corrupt_grid_and_foreign_platform_reject_legacy() {
        let base = temp_root("reject-corrupt-legacy");
        let user_root = base.join("appdata/EOStage");
        fs::create_dir_all(&user_root).unwrap();

        let check_rejected = |legacy_root: &Path, label: &str| {
            let inputs = RuntimeRootInputs {
                env_override: None,
                executable: None,
                current_dir: None,
                user_root: user_root.clone(),
                legacy_roots: vec![legacy_root.to_path_buf()],
            };
            assert!(
                validate_legacy_runtime_root(legacy_root).is_err(),
                "{label}: validate_legacy_runtime_root must fail"
            );
            assert_eq!(
                inputs.readonly_legacy_root(),
                None,
                "{label}: readonly_legacy_root must be None"
            );
            assert_eq!(
                inputs.discover_gis_product_roots(),
                None,
                "{label}: discover_gis_product_roots must be None"
            );
            assert!(
                !LazyNativeGisEngine::discover_product_with(&inputs).is_discovered(),
                "{label}: lazy engine must stay unavailable"
            );
        };

        // 1. Same-size tampered hash
        let bad_hash = base.join("legacy-bad-hash");
        write_valid_gis_dir(&bad_hash, &host_runtime_id());
        let mut tampered = b"FAKE_GDAL_SHARED_LIB_PAYLOAD_BYTES".to_vec();
        tampered[0] = b'X';
        fs::write(bad_hash.join("runtime/gis/bin/libgdal.bin"), &tampered).unwrap();
        check_rejected(&bad_hash, "same-size hash tamper");

        // 2. Missing payload
        let missing_payload = base.join("legacy-missing-payload");
        write_valid_gis_dir(&missing_payload, &host_runtime_id());
        fs::remove_file(missing_payload.join("runtime/gis/share/proj/proj.db")).unwrap();
        check_rejected(&missing_payload, "missing proj.db");

        // 3. Extra unexpected file outside manifest
        let extra_file = base.join("legacy-extra-file");
        write_valid_gis_dir(&extra_file, &host_runtime_id());
        fs::write(extra_file.join("runtime/gis/bin/rogue.bin"), b"rogue").unwrap();
        check_rejected(&extra_file, "extra unmanifested file");

        // 4. Foreign platform runtime ID
        let foreign = base.join("legacy-foreign");
        write_valid_gis_dir(&foreign, foreign_runtime_id());
        check_rejected(&foreign, "foreign platform");

        // 5. Unknown runtime ID lacking positive OS/arch tokens
        let unknown_id = base.join("legacy-unknown-id");
        write_valid_gis_dir(&unknown_id, "custom-runtime-1.0.0");
        check_rejected(&unknown_id, "unknown runtime id");

        // 6. Malformed vertical-grid manifest with missing payload
        let bad_grid_manifest = base.join("legacy-bad-grid-manifest");
        write_valid_gis_dir(&bad_grid_manifest, &host_runtime_id());
        fs::create_dir_all(bad_grid_manifest.join("runtime/vertical-grids")).unwrap();
        fs::write(
            bad_grid_manifest.join("runtime/vertical-grids/manifest.json"),
            br#"[{"filename":"egm96/missing.tif"}]"#,
        )
        .unwrap();
        check_rejected(&bad_grid_manifest, "malformed grid manifest");

        // 7. Tampered vertical-grid payload hash
        let bad_grid_hash = base.join("legacy-bad-grid-hash");
        write_valid_gis_dir(&bad_grid_hash, &host_runtime_id());
        write_valid_grid_dir(&bad_grid_hash);
        fs::write(
            bad_grid_hash.join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif"),
            b"II\x2a\x00\x08\x00\x00\x00TAMPERED_BYTES",
        )
        .unwrap();
        check_rejected(&bad_grid_hash, "tampered grid hash");

        // 8. Grids-only legacy root (no runtime/gis) must be rejected unconditionally (NM2)
        let grids_only = base.join("legacy-grids-only");
        write_valid_grid_dir(&grids_only);
        check_rejected(&grids_only, "grids-only without runtime/gis");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn non_legacy_current_env_exe_gis_requires_full_validation_before_discovery() {
        let base = temp_root("nm1-non-legacy-full-validate");
        let user_root = base.join("appdata/EOStage");
        let env_root = base.join("env-rt");
        let legacy_root = base.join("home/EOStage");

        write_valid_gis_dir(&user_root, &host_runtime_id());
        write_valid_gis_dir(&env_root, &host_runtime_id());
        write_valid_gis_dir(&legacy_root, &host_runtime_id());

        // 1. Tamper current user_root GDAL payload (same size) -> engine must NOT discover it or legacy
        let mut tampered = b"FAKE_GDAL_SHARED_LIB_PAYLOAD_BYTES".to_vec();
        tampered[0] = b'Z';
        fs::write(user_root.join("runtime/gis/bin/libgdal.bin"), &tampered).unwrap();
        let current_inputs = RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };
        assert_eq!(current_inputs.discover_gis_product_roots(), None);
        assert!(!LazyNativeGisEngine::discover_product_with(&current_inputs).is_discovered());

        // 2. Tamper env_override GDAL payload (same size) with empty current -> must NOT discover env or legacy
        let empty_user = base.join("empty-appdata/EOStage");
        fs::create_dir_all(&empty_user).unwrap();
        fs::write(env_root.join("runtime/gis/bin/libgdal.bin"), &tampered).unwrap();
        let env_inputs = RuntimeRootInputs {
            env_override: Some(env_root),
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: empty_user,
            legacy_roots: vec![legacy_root.clone()],
        };
        assert_eq!(env_inputs.discover_gis_product_roots(), None);
        assert!(!LazyNativeGisEngine::discover_product_with(&env_inputs).is_discovered());

        // 3. Round-2 NM1: valid current GIS + same-size tampered adjacent vertical-grid payload -> rejected
        let valid_gis_bad_grid_user = base.join("appdata-bad-grid/EOStage");
        write_valid_gis_dir(&valid_gis_bad_grid_user, &host_runtime_id());
        write_valid_grid_dir(&valid_gis_bad_grid_user);
        let mut tampered_tif = b"II\x2a\x00\x08\x00\x00\x00EGM96_GRID_BYTES".to_vec();
        *tampered_tif.last_mut().unwrap() = b'!';
        fs::write(
            valid_gis_bad_grid_user.join("runtime/vertical-grids/egm96/us_nga_egm96_15.tif"),
            &tampered_tif,
        )
        .unwrap();
        let bad_grid_inputs = RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: valid_gis_bad_grid_user,
            legacy_roots: vec![legacy_root.clone()],
        };
        assert_eq!(bad_grid_inputs.discover_gis_product_roots(), None);
        assert!(!LazyNativeGisEngine::discover_product_with(&bad_grid_inputs).is_discovered());

        // 4. Valid manifest hash/size for a non-TIFF grid payload -> rejected
        let non_tif_user = base.join("appdata-nontif-grid/EOStage");
        write_valid_gis_dir(&non_tif_user, &host_runtime_id());
        let non_tif_vg = non_tif_user.join("runtime/vertical-grids");
        fs::create_dir_all(non_tif_vg.join("egm96")).unwrap();
        let non_tif_bytes = b"NOT_A_TIFF_HEADER_BUT_HASH_MATCHES";
        fs::write(non_tif_vg.join("egm96/us_nga_egm96_15.tif"), non_tif_bytes).unwrap();
        let non_tif_manifest = json!([{
            "grid_id": "us_nga_egm96_15",
            "model": "EGM96",
            "vertical_crs": "EPSG:5773",
            "target_vertical_crs": "EPSG:5773",
            "source_horizontal_crs": "EPSG:4326",
            "source_vertical_crs": "EPSG:4979",
            "target_horizontal_crs": "EPSG:4326",
            "direction": "bidirectional",
            "filename": "egm96/us_nga_egm96_15.tif",
            "version": "1.0.0",
            "source": "test-fixture",
            "sha256": sha256_hex(non_tif_bytes),
            "expected_bytes": non_tif_bytes.len() as u64,
            "coverage": "global",
            "resolution": "15m",
            "license": "Public Domain",
            "bundled": true,
            "production_admitted": true,
            "applicable_transformations": ["WGS84_ELLIPSOIDAL_TO_EGM96"]
        }]);
        fs::write(
            non_tif_vg.join("manifest.json"),
            serde_json::to_vec_pretty(&non_tif_manifest).unwrap(),
        )
        .unwrap();
        let non_tif_inputs = RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: non_tif_user.clone(),
            legacy_roots: vec![legacy_root],
        };
        assert!(validate_vertical_grid_dir(&non_tif_vg).is_err());
        assert!(validate_legacy_runtime_root(&non_tif_user).is_err());
        assert_eq!(non_tif_inputs.discover_gis_product_roots(), None);
        assert!(!LazyNativeGisEngine::discover_product_with(&non_tif_inputs).is_discovered());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn alias_read_and_write_entry_points_all_fail_closed_and_cache_is_bounded() {
        let base = temp_root("nm5-alias-and-m1-cache");
        let legacy_root = base.join("home/EOStage");
        write_valid_gis_dir(&legacy_root, &host_runtime_id());
        write_valid_grid_dir(&legacy_root);

        // Current == legacy alias must fail closed across read and write seams
        let aliased = RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: legacy_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };
        assert!(aliased.user_root_aliases_legacy());
        assert!(aliased.writable_user_root().is_err());
        assert_eq!(aliased.readonly_legacy_root(), None);
        assert_eq!(aliased.readonly_component_root(), None);
        assert_eq!(aliased.discover_gis_product_roots(), None);
        assert!(!LazyNativeGisEngine::discover_product_with(&aliased).is_discovered());

        // m1: cache stays bounded and invalidates immediately on same-size content tamper
        for i in 0..(MAX_VALIDATION_CACHE_ENTRIES + 4) {
            let root = base.join(format!("cache-root-{i}"));
            let gis = write_valid_gis_dir(&root, &host_runtime_id());
            assert!(validate_gis_runtime_dir(&gis).is_ok());
        }
        let cache_len = VALIDATED_GIS
            .get()
            .and_then(|m| m.lock().ok())
            .map(|g| g.len())
            .unwrap_or(0);
        assert!(
            cache_len <= MAX_VALIDATION_CACHE_ENTRIES,
            "cache len {cache_len} exceeded bound {MAX_VALIDATION_CACHE_ENTRIES}"
        );

        let mut tampered = b"FAKE_GDAL_SHARED_LIB_PAYLOAD_BYTES".to_vec();
        tampered[0] = b'Q';
        fs::write(legacy_root.join("runtime/gis/bin/libgdal.bin"), &tampered).unwrap();
        assert!(validate_legacy_runtime_root(&legacy_root).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn env_cwd_exe_legacy_cannot_override_current_and_non_legacy_env_beats_legacy() {
        let base = temp_root("env-cwd-exe-precedence");
        let user_root = base.join("appdata/EOStage");
        let legacy_root = base.join("home/EOStage");
        let alt_env_root = base.join("alt-env");

        fs::create_dir_all(&user_root).unwrap();
        let legacy_gis = write_valid_gis_dir(&legacy_root, &host_runtime_id());
        let alt_gis = write_valid_gis_dir(&alt_env_root, &host_runtime_id());
        let alt_grids = write_valid_grid_dir(&alt_env_root);

        // 1. Empty current + valid non-legacy env + valid legacy -> non-legacy env wins
        let inputs_alt = RuntimeRootInputs {
            env_override: Some(alt_env_root.clone()),
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };
        assert_eq!(inputs_alt.readonly_legacy_root(), None);
        assert_eq!(
            inputs_alt.discover_gis_product_roots_with_probe(|_, _| Ok(())),
            Some((alt_gis, alt_grids))
        );

        // 2. Populated current (non-GIS component) + legacy env/cwd/exe -> legacy completely ignored
        fs::create_dir_all(user_root.join("runtime/vertical-grids")).unwrap();
        let inputs_legacy_overrides = RuntimeRootInputs {
            env_override: Some(legacy_gis.clone()),
            executable: Some(legacy_root.join("EOStage")),
            current_dir: Some(legacy_root.clone()),
            user_root: user_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
        };
        assert_eq!(inputs_legacy_overrides.non_legacy_env_override(), None);
        assert_eq!(inputs_legacy_overrides.env_product_root(), None);
        assert_eq!(inputs_legacy_overrides.readonly_legacy_root(), None);
        assert_eq!(inputs_legacy_overrides.discover_gis_product_roots(), None);
        assert!(
            !LazyNativeGisEngine::discover_product_with(&inputs_legacy_overrides).is_discovered()
        );

        // 3. Corrupt legacy via env override cannot bypass full validation
        let empty_user = base.join("appdata-empty/EOStage");
        fs::create_dir_all(&empty_user).unwrap();
        fs::remove_file(legacy_gis.join("share/proj/proj.db")).unwrap();
        let inputs_corrupt_env = RuntimeRootInputs {
            env_override: Some(legacy_gis),
            executable: Some(legacy_root.join("EOStage")),
            current_dir: Some(legacy_root.clone()),
            user_root: empty_user,
            legacy_roots: vec![legacy_root],
        };
        assert_eq!(inputs_corrupt_env.discover_gis_product_roots(), None);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn real_loadability_probe_rejects_corrupt_shared_library_without_leaking_paths() {
        let base = temp_root("corrupt-shared-lib-probe");
        let user_root = base.join("appdata/EOStage");
        let lib_ext = if cfg!(target_os = "macos") {
            "dylib"
        } else if cfg!(windows) {
            "dll"
        } else {
            "so"
        };
        let gis = user_root.join("runtime/gis");
        let bin = gis.join("bin");
        let proj = gis.join("share/proj");
        let gdal = gis.join("share/gdal");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&proj).unwrap();
        fs::create_dir_all(&gdal).unwrap();

        let gdal_name = format!("libgdal.{lib_ext}");
        let proj_name = format!("libproj.{lib_ext}");
        let gdal_bytes = b"NOT_A_REAL_GDAL_SHARED_LIBRARY";
        let proj_bytes = b"NOT_A_REAL_PROJ_SHARED_LIBRARY";
        let proj_db_bytes = b"SQLite format 3\0PROJ_DB_FIXTURE";
        let gdal_data_bytes = b"GDAL_DATA_FIXTURE";

        fs::write(bin.join(&gdal_name), gdal_bytes).unwrap();
        fs::write(bin.join(&proj_name), proj_bytes).unwrap();
        fs::write(proj.join("proj.db"), proj_db_bytes).unwrap();
        fs::write(gdal.join("pcs.csv"), gdal_data_bytes).unwrap();

        let manifest = json!({
            "schema_version": 1,
            "runtime_id": host_runtime_id(),
            "gdal_version": "3.10.0",
            "proj_version": "9.5.0",
            "gdal_library": format!("bin/{gdal_name}"),
            "proj_library": format!("bin/{proj_name}"),
            "gdal_data_dir": "share/gdal",
            "proj_data_dir": "share/proj",
            "drivers": ["GTiff", "ENVI"],
            "proj_network": "disabled",
            "files": [
                {
                    "relative_path": format!("bin/{gdal_name}"),
                    "bytes": gdal_bytes.len(),
                    "sha256": sha256_hex(gdal_bytes)
                },
                {
                    "relative_path": format!("bin/{proj_name}"),
                    "bytes": proj_bytes.len(),
                    "sha256": sha256_hex(proj_bytes)
                },
                {
                    "relative_path": "share/proj/proj.db",
                    "bytes": proj_db_bytes.len(),
                    "sha256": sha256_hex(proj_db_bytes)
                },
                {
                    "relative_path": "share/gdal/pcs.csv",
                    "bytes": gdal_data_bytes.len(),
                    "sha256": sha256_hex(gdal_data_bytes)
                }
            ]
        });
        fs::write(
            gis.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        write_valid_grid_dir(&user_root);

        // Manifest closure itself passes...
        assert!(validate_gis_runtime_dir(&gis).is_ok());
        // ...but the real dynamic-library probe MUST fail closed with a sanitized message.
        let err = probe_gis_runtime_loadable(&gis)
            .expect_err("corrupt shared library must fail loadability probe");
        assert!(
            err.contains("动态库加载失败"),
            "expected Chinese loader diagnostic, got: {err}"
        );
        assert!(
            !err.contains(&base.display().to_string()),
            "sanitized loader diagnostic must not leak host path: {err}"
        );

        let inputs = RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root,
            legacy_roots: Vec::new(),
        };
        assert_eq!(inputs.discover_gis_product_roots(), None);
        assert!(!LazyNativeGisEngine::discover_product_with(&inputs).is_discovered());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unloadable_higher_priority_candidate_falls_through_to_loadable_user_root() {
        let base = temp_root("fallback-after-load-probe-fail");
        let exe_root = base.join("portable-app");
        let user_root = base.join("appdata/EOStage");
        let exe_gis = write_valid_gis_dir(&exe_root, &host_runtime_id());
        write_valid_grid_dir(&exe_root);
        let user_gis = write_valid_gis_dir(&user_root, &host_runtime_id());
        let user_grids = write_valid_grid_dir(&user_root);

        let inputs = RuntimeRootInputs {
            env_override: None,
            executable: Some(exe_root.join("EOStage")),
            current_dir: Some(base.join("work")),
            user_root,
            legacy_roots: Vec::new(),
        };

        let mut probed = Vec::new();
        let selected = inputs.discover_gis_product_roots_with_probe(|dir, _| {
            probed.push(dir.to_path_buf());
            if dir == exe_gis {
                Err("GDAL 动态库加载失败".to_owned())
            } else {
                Ok(())
            }
        });
        assert_eq!(probed, vec![exe_gis, user_gis.clone()]);
        assert_eq!(selected, Some((user_gis, user_grids)));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn split_dirs_probe_matches_gdal_first_order_and_preserves_proj_only_discovery() {
        let base = temp_root("split-dirs-gdal-first-proj-only");
        let user_root = base.join("appdata/EOStage");
        let lib_ext = if cfg!(target_os = "macos") {
            "dylib"
        } else if cfg!(windows) {
            "dll"
        } else {
            "so"
        };
        let gis = user_root.join("runtime/gis");
        let gdal_dir = gis.join("bin_gdal");
        let proj_dir = gis.join("bin_proj");
        let proj_data = gis.join("share/proj");
        let gdal_data = gis.join("share/gdal");
        fs::create_dir_all(&gdal_dir).unwrap();
        fs::create_dir_all(&proj_dir).unwrap();
        fs::create_dir_all(&proj_data).unwrap();
        fs::create_dir_all(&gdal_data).unwrap();

        let gdal_rel = format!("bin_gdal/libgdal.{lib_ext}");
        let proj_rel = format!("bin_proj/libproj.{lib_ext}");
        let gdal_bytes = b"CORRUPT_SPLIT_GDAL_LIBRARY";
        let proj_bytes = b"CORRUPT_SPLIT_PROJ_LIBRARY";
        let proj_db_bytes = b"SQLite format 3\0PROJ_DB_FIXTURE";
        let gdal_data_bytes = b"GDAL_DATA_FIXTURE";

        fs::write(gis.join(&gdal_rel), gdal_bytes).unwrap();
        fs::write(gis.join(&proj_rel), proj_bytes).unwrap();
        fs::write(proj_data.join("proj.db"), proj_db_bytes).unwrap();
        fs::write(gdal_data.join("pcs.csv"), gdal_data_bytes).unwrap();

        let manifest = json!({
            "schema_version": 1,
            "runtime_id": host_runtime_id(),
            "gdal_version": "3.10.0",
            "proj_version": "9.5.0",
            "gdal_library": gdal_rel,
            "proj_library": proj_rel,
            "gdal_data_dir": "share/gdal",
            "proj_data_dir": "share/proj",
            "drivers": ["GTiff", "ENVI"],
            "proj_network": "disabled",
            "files": [
                {
                    "relative_path": gdal_rel,
                    "bytes": gdal_bytes.len(),
                    "sha256": sha256_hex(gdal_bytes)
                },
                {
                    "relative_path": proj_rel,
                    "bytes": proj_bytes.len(),
                    "sha256": sha256_hex(proj_bytes)
                },
                {
                    "relative_path": "share/proj/proj.db",
                    "bytes": proj_db_bytes.len(),
                    "sha256": sha256_hex(proj_db_bytes)
                },
                {
                    "relative_path": "share/gdal/pcs.csv",
                    "bytes": gdal_data_bytes.len(),
                    "sha256": sha256_hex(gdal_data_bytes)
                }
            ]
        });
        fs::write(
            gis.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        write_valid_grid_dir(&user_root);

        let identity = validate_gis_runtime_dir(&gis).expect("manifest closure valid");

        // Full probe MUST attempt GDAL before PROJ — matching NativeGisRuntime::load_identity
        // exactly, even when PROJ lives in a separate directory.
        let full_probe_err = probe_gis_runtime_libraries(&gis, &identity)
            .expect_err("split corrupt GDAL must fail full probe");
        assert!(
            full_probe_err.contains("GDAL 动态库加载失败"),
            "full probe must load GDAL first, got: {full_probe_err}"
        );
        let runtime_err = crate::runtime::NativeGisRuntime::load_identity(&identity)
            .err()
            .expect("production load_identity must also fail on GDAL first")
            .to_string();
        assert!(
            runtime_err.contains("GDAL runtime could not be loaded"),
            "production load_identity must fail on GDAL first, got: {runtime_err}"
        );

        // PROJ-only probe MUST target PROJ directly and never touch GDAL.
        let proj_probe_err = probe_gis_runtime_proj_library(&gis, &identity)
            .expect_err("corrupt PROJ must fail PROJ-only probe");
        assert!(
            proj_probe_err.contains("PROJ 动态库加载失败"),
            "PROJ-only probe must report PROJ failure, got: {proj_probe_err}"
        );

        // Simulate broken GDAL with usable PROJ: PROJ-only coordinate discovery
        // succeeds while full GDAL/DEM discovery fails closed.
        let inputs = RuntimeRootInputs {
            env_override: None,
            executable: Some(base.join("app/EOStage")),
            current_dir: Some(base.join("work")),
            user_root,
            legacy_roots: Vec::new(),
        };
        let coord_engine =
            LazyNativeGisEngine::discover_product_for_coordinate_with_probe(&inputs, |_, _| Ok(()));
        assert!(coord_engine.is_discovered());
        let full_engine = LazyNativeGisEngine::discover_product_with_probe(&inputs, |_, _| {
            Err("GDAL 动态库加载失败".to_owned())
        });
        assert!(!full_engine.is_discovered());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn writable_user_root_returns_canonical_current_and_fails_closed_on_aliases() {
        let base = temp_root("writable-alias");
        let home = base.join("home");
        let legacy_root = home.join("EOStage");
        let safe_user = base.join("appdata/EOStage");
        fs::create_dir_all(&legacy_root).unwrap();
        fs::create_dir_all(&safe_user).unwrap();

        // Normal safe current root returns canonical path
        let ok_inputs = RuntimeRootInputs {
            user_root: safe_user.clone(),
            legacy_roots: vec![legacy_root.clone()],
            ..Default::default()
        };
        assert_eq!(
            ok_inputs.writable_user_root().expect("safe root writable"),
            fs::canonicalize(&safe_user).unwrap()
        );

        // Direct alias (e.g. XDG_DATA_HOME=$HOME -> user_root == $HOME/EOStage)
        let direct_alias = RuntimeRootInputs {
            user_root: legacy_root.clone(),
            legacy_roots: vec![legacy_root.clone()],
            ..Default::default()
        };
        assert!(direct_alias
            .writable_user_root()
            .unwrap_err()
            .contains("RUNTIME_ROOT_LEGACY_ALIAS"));

        // Child inside legacy
        let child_alias = RuntimeRootInputs {
            user_root: legacy_root.join("nested"),
            legacy_roots: vec![legacy_root.clone()],
            ..Default::default()
        };
        assert!(child_alias
            .writable_user_root()
            .unwrap_err()
            .contains("RUNTIME_ROOT_LEGACY_ALIAS"));

        // Parent containing legacy (e.g. user_root == $HOME)
        let parent_alias = RuntimeRootInputs {
            user_root: home.clone(),
            legacy_roots: vec![legacy_root.clone()],
            ..Default::default()
        };
        assert!(parent_alias
            .writable_user_root()
            .unwrap_err()
            .contains("RUNTIME_ROOT_LEGACY_ALIAS"));

        // Parent-dir traversal through a nonexistent segment toward legacy fails closed:
        // POSIX rejects `..` across a nonexistent directory (RUNTIME_ROOT_UNRESOLVABLE),
        // while Win32 lexically collapses `nonexistent\..` onto the existing legacy root
        // before opening (RUNTIME_ROOT_LEGACY_ALIAS).
        let traversal = RuntimeRootInputs {
            user_root: base
                .join("nonexistent")
                .join("..")
                .join("home")
                .join("EOStage"),
            legacy_roots: vec![legacy_root.clone()],
            ..Default::default()
        };
        let traversal_err = traversal.writable_user_root().unwrap_err();
        #[cfg(windows)]
        assert!(
            traversal_err.contains("RUNTIME_ROOT_LEGACY_ALIAS"),
            "unexpected Windows traversal error: {traversal_err}"
        );
        #[cfg(not(windows))]
        assert!(
            traversal_err.contains("RUNTIME_ROOT_UNRESOLVABLE"),
            "unexpected non-Windows traversal error: {traversal_err}"
        );

        // Truly unresolvable trailing `..` over a nonexistent ancestor fails closed
        // with RUNTIME_ROOT_UNRESOLVABLE on all platforms (including Windows).
        let unresolvable_tail = RuntimeRootInputs {
            user_root: base.join("nonexistent").join("leaf").join(".."),
            legacy_roots: vec![legacy_root.clone()],
            ..Default::default()
        };
        let unresolvable_err = unresolvable_tail.writable_user_root().unwrap_err();
        assert!(
            unresolvable_err.contains("RUNTIME_ROOT_UNRESOLVABLE"),
            "unexpected unresolvable tail error: {unresolvable_err}"
        );

        #[cfg(unix)]
        {
            // Symlink to legacy fails closed
            let link_to_legacy = base.join("link-legacy");
            std::os::unix::fs::symlink(&legacy_root, &link_to_legacy).unwrap();
            let sym_alias = RuntimeRootInputs {
                user_root: link_to_legacy,
                legacy_roots: vec![legacy_root.clone()],
                ..Default::default()
            };
            assert!(sym_alias
                .writable_user_root()
                .unwrap_err()
                .contains("RUNTIME_ROOT_LEGACY_ALIAS"));

            // Symlink to safe non-legacy returns canonical target
            let link_to_safe = base.join("link-safe");
            std::os::unix::fs::symlink(&safe_user, &link_to_safe).unwrap();
            let sym_safe = RuntimeRootInputs {
                user_root: link_to_safe,
                legacy_roots: vec![legacy_root.clone()],
                ..Default::default()
            };
            assert_eq!(
                sym_safe.writable_user_root().unwrap(),
                fs::canonicalize(&safe_user).unwrap()
            );

            // Dangling symlink fails closed
            let dangling = base.join("dangling-link");
            std::os::unix::fs::symlink(base.join("does-not-exist"), &dangling).unwrap();
            let sym_dangling = RuntimeRootInputs {
                user_root: dangling,
                legacy_roots: vec![legacy_root],
                ..Default::default()
            };
            assert!(sym_dangling
                .writable_user_root()
                .unwrap_err()
                .contains("RUNTIME_ROOT_UNRESOLVABLE"));
        }

        let _ = fs::remove_dir_all(&base);
    }
}
