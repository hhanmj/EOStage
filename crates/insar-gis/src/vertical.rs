use super::{NativeGisError, NativeGisErrorCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VerticalGridReadiness {
    Ready,
    Missing,
    IdentityMismatch,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VerticalGridManifest {
    pub grid_id: String,
    pub model: String,
    pub vertical_crs: String,
    pub target_vertical_crs: String,
    pub source_horizontal_crs: String,
    pub source_vertical_crs: String,
    pub target_horizontal_crs: String,
    pub direction: String,
    pub filename: String,
    pub version: String,
    pub source: String,
    pub sha256: String,
    pub expected_bytes: u64,
    pub coverage: String,
    pub resolution: String,
    pub license: String,
    pub bundled: bool,
    pub production_admitted: bool,
    pub applicable_transformations: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct VerticalGridRegistry {
    roots: Vec<PathBuf>,
    entries: BTreeMap<String, (PathBuf, VerticalGridManifest)>,
    verified: Arc<Mutex<BTreeMap<String, VerifiedGridIdentity>>>,
}

#[derive(Clone, Debug)]
struct VerifiedGridIdentity {
    root: PathBuf,
    manifest_sha256: String,
    bytes: u64,
    modified: SystemTime,
}

impl VerticalGridRegistry {
    pub fn load(root: impl AsRef<Path>) -> Result<Self, NativeGisError> {
        Self::load_overlaid(&[root.as_ref()])
    }

    /// Load vertical grid manifests from multiple roots in priority order
    /// (earlier roots override later roots on matching model names, while
    /// non-overlapping models from every root remain available).
    ///
    /// This lets an on-demand `runtime/vertical-grids` installation (e.g.
    /// EGM2008) layer on top of a bundled `runtime/gis/vertical-grids` (e.g.
    /// EGM96) without shadowing it.
    pub fn load_overlaid<P: AsRef<Path>>(roots: &[P]) -> Result<Self, NativeGisError> {
        let mut registry = Self::default();
        for raw_root in roots {
            let root = raw_root.as_ref().to_path_buf();
            let manifest_path = root.join("manifest.json");
            if !manifest_path.is_file() {
                continue;
            }
            if registry.roots.iter().any(|existing| existing == &root) {
                continue;
            }
            let bytes = fs::read(&manifest_path)
                .map_err(|_| mismatch("vertical grid manifest cannot be read"))?;
            let entries: Vec<VerticalGridManifest> = serde_json::from_slice(&bytes)
                .map_err(|_| mismatch("vertical grid manifest is invalid"))?;
            let mut seen_in_root = std::collections::BTreeSet::new();
            for entry in entries {
                validate_entry(&entry)?;
                let model_key = entry.model.to_ascii_uppercase();
                if !seen_in_root.insert(model_key.clone()) {
                    return Err(mismatch("vertical grid models must be unique"));
                }
                // Earlier roots win on model conflicts; later roots fill gaps.
                registry
                    .entries
                    .entry(model_key)
                    .or_insert_with(|| (root.clone(), entry));
            }
            registry.roots.push(root);
        }
        Ok(registry)
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    pub fn entries(&self) -> impl Iterator<Item = &VerticalGridManifest> {
        self.entries.values().map(|(_, entry)| entry)
    }

    pub fn readiness(&self, model: &str) -> VerticalGridReadiness {
        let key = model.to_ascii_uppercase();
        let Some((root, entry)) = self.entries.get(&key) else {
            return VerticalGridReadiness::Missing;
        };
        if !entry.bundled {
            return VerticalGridReadiness::Missing;
        }
        let path = root.join(&entry.filename);
        let Ok(metadata) = fs::metadata(&path) else {
            return VerticalGridReadiness::Missing;
        };
        if !metadata.is_file() || metadata.len() != entry.expected_bytes {
            return VerticalGridReadiness::IdentityMismatch;
        }
        let modified = metadata.modified().ok();
        if let Some(modified) = modified {
            if self
                .verified
                .lock()
                .ok()
                .and_then(|verified| {
                    verified
                        .get(&key)
                        .filter(|identity| {
                            identity.root == *root
                                && identity.manifest_sha256.eq_ignore_ascii_case(&entry.sha256)
                                && identity.bytes == entry.expected_bytes
                                && identity.modified == modified
                        })
                        .cloned()
                })
                .is_some()
            {
                return VerticalGridReadiness::Ready;
            }
        }
        let Ok(actual_sha256) = sha256_file(&path) else {
            return VerticalGridReadiness::IdentityMismatch;
        };
        if actual_sha256.eq_ignore_ascii_case(&entry.sha256) {
            if let Some(modified) = modified {
                if let Ok(mut verified) = self.verified.lock() {
                    verified.insert(
                        key,
                        VerifiedGridIdentity {
                            root: root.clone(),
                            manifest_sha256: entry.sha256.clone(),
                            bytes: entry.expected_bytes,
                            modified,
                        },
                    );
                }
            }
            VerticalGridReadiness::Ready
        } else {
            if let Ok(mut verified) = self.verified.lock() {
                verified.remove(&key);
            }
            VerticalGridReadiness::IdentityMismatch
        }
    }

    pub fn require(&self, model: &str) -> Result<&VerticalGridManifest, NativeGisError> {
        let Some((_, entry)) = self.entries.get(&model.to_ascii_uppercase()) else {
            return Err(missing(format!("vertical grid {model} is not registered")));
        };
        match self.readiness(model) {
            VerticalGridReadiness::Ready => {
                if entry.production_admitted {
                    Ok(entry)
                } else {
                    Err(not_admitted(format!(
                        "vertical grid {model} is valid but not production-admitted"
                    )))
                }
            }
            VerticalGridReadiness::Missing => {
                Err(missing(format!("vertical grid {model} is not bundled")))
            }
            VerticalGridReadiness::IdentityMismatch => Err(mismatch(format!(
                "vertical grid {model} identity does not match its manifest"
            ))),
        }
    }

    pub fn required_path(&self, model: &str) -> Result<PathBuf, NativeGisError> {
        let key = model.to_ascii_uppercase();
        let entry = self.require(model)?;
        let (root, _) = self
            .entries
            .get(&key)
            .ok_or_else(|| missing(format!("vertical grid {model} is not bundled")))?;
        Ok(root.join(&entry.filename))
    }

    #[cfg(test)]
    fn verified_model_count(&self) -> usize {
        self.verified
            .lock()
            .map(|verified| verified.len())
            .unwrap_or(0)
    }
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    // Keep the one-megabyte streaming buffer on the heap. The packaged
    // Windows executable's main thread has a comparatively small stack, and
    // placing this buffer there made the first requested grid verification
    // terminate with STATUS_STACK_OVERFLOW before any DEM work could start.
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn validate_entry(entry: &VerticalGridManifest) -> Result<(), NativeGisError> {
    if entry.grid_id.trim().is_empty()
        || entry.model.trim().is_empty()
        || entry.vertical_crs.trim().is_empty()
        || entry.target_vertical_crs.trim().is_empty()
        || entry.source_horizontal_crs.trim().is_empty()
        || entry.source_vertical_crs.trim().is_empty()
        || entry.target_horizontal_crs.trim().is_empty()
        || entry.direction.trim().is_empty()
        || entry.version.trim().is_empty()
        || entry.source.trim().is_empty()
        || entry.coverage.trim().is_empty()
        || entry.resolution.trim().is_empty()
        || entry.license.trim().is_empty()
        || entry.expected_bytes == 0
        || entry.sha256.len() != 64
        || !safe_relative_path(&entry.filename)
        || entry.applicable_transformations.is_empty()
        || (entry.production_admitted && !entry.bundled)
    {
        return Err(mismatch(
            "vertical grid identity or provenance is incomplete",
        ));
    }
    Ok(())
}

fn safe_relative_path(value: &str) -> bool {
    let path = Path::new(value);
    !path.as_os_str().is_empty()
        && path.components().all(|component| {
            !matches!(
                component,
                Component::RootDir | Component::Prefix(_) | Component::ParentDir
            )
        })
}

fn missing(reason: impl Into<String>) -> NativeGisError {
    NativeGisError::contract(NativeGisErrorCode::VerticalGridMissing, reason)
}

fn mismatch(reason: impl Into<String>) -> NativeGisError {
    NativeGisError::contract(NativeGisErrorCode::VerticalGridIdentityMismatch, reason)
}

fn not_admitted(reason: impl Into<String>) -> NativeGisError {
    NativeGisError::contract(
        NativeGisErrorCode::VerticalGridNotProductionAdmitted,
        reason,
    )
}

#[cfg(test)]
mod tests {
    use super::{VerticalGridReadiness, VerticalGridRegistry};
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::fs;

    #[test]
    fn egm2008_missing_is_typed_and_does_not_fallback_to_egm96() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-vertical-grid-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("test directory");
        fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&json!([{
                "grid_id": "egm2008-global",
                "model": "EGM2008",
                "vertical_crs": "EGM2008",
                "target_vertical_crs": "EPSG:3855",
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": "egm2008.npz",
                "version": "fixture",
                "source": "fixture-source",
                "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                "expected_bytes": 1,
                "coverage": "world",
                "resolution": "fixture",
                "license": "pending-reviewed-source",
                "bundled": true,
                "production_admitted": false,
                "applicable_transformations": ["EGM2008_TO_WGS84_ELLIPSOID"]
            }]))
            .expect("manifest JSON"),
        )
        .expect("manifest file");
        let registry = VerticalGridRegistry::load(&root).expect("registry");
        assert_eq!(
            registry.readiness("EGM2008"),
            VerticalGridReadiness::Missing
        );
        assert_eq!(
            registry.require("EGM2008").unwrap_err().code().as_str(),
            "VERTICAL_GRID_MISSING"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn reviewed_manifest_retains_explicit_vertical_contract_and_admission() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-vertical-grid-contract-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("test directory");
        fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&json!([{
                "grid_id": "egm2008-global",
                "model": "EGM2008",
                "vertical_crs": "EPSG:3855",
                "target_vertical_crs": "EPSG:3855",
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": "egm2008.tif",
                "version": "nga-reviewed-2019",
                "source": "NGA-derived PROJ GeoTIFF",
                "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                "expected_bytes": 1,
                "coverage": "world",
                "resolution": "2.5 arc-minute",
                "license": "public-domain",
                "bundled": true,
                "production_admitted": true,
                "applicable_transformations": [
                    "WGS84_ELLIPSOIDAL_TO_EGM2008",
                    "EGM2008_TO_WGS84_ELLIPSOIDAL"
                ]
            }]))
            .expect("manifest JSON"),
        )
        .expect("manifest file");
        let registry = VerticalGridRegistry::load(&root).expect("reviewed registry");
        let entry = registry.entries().next().expect("one reviewed entry");
        assert_eq!(entry.target_vertical_crs, "EPSG:3855");
        assert_eq!(entry.source_horizontal_crs, "EPSG:4326");
        assert_eq!(entry.source_vertical_crs, "EPSG:4979");
        assert_eq!(entry.target_horizontal_crs, "EPSG:4326");
        assert_eq!(entry.direction, "bidirectional");
        assert_eq!(entry.coverage, "world");
        assert_eq!(entry.resolution, "2.5 arc-minute");
        assert!(entry.production_admitted);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn production_admission_requires_a_bundled_grid() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-vertical-grid-admission-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("test directory");
        fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&json!([{
                "grid_id": "egm96-global",
                "model": "EGM96",
                "vertical_crs": "EPSG:5773",
                "target_vertical_crs": "EPSG:5773",
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": "egm96.tif",
                "version": "fixture",
                "source": "fixture-source",
                "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                "expected_bytes": 1,
                "coverage": "world",
                "resolution": "15 arc-minute",
                "license": "fixture-license",
                "bundled": false,
                "production_admitted": true,
                "applicable_transformations": ["EGM96_TO_WGS84_ELLIPSOID"]
            }]))
            .expect("manifest JSON"),
        )
        .expect("manifest file");
        let error = VerticalGridRegistry::load(&root)
            .expect_err("an unbundled grid cannot be production-admitted");
        assert_eq!(error.code().as_str(), "VERTICAL_GRID_IDENTITY_MISMATCH");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn require_rejects_a_valid_but_non_admitted_grid() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-vertical-grid-non-admitted-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("test directory");
        let grid = b"valid-fixture-grid";
        fs::write(root.join("egm96.tif"), grid).expect("grid file");
        let mut digest = Sha256::new();
        digest.update(grid);
        fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&json!([{
                "grid_id": "egm96-global",
                "model": "EGM96",
                "vertical_crs": "EPSG:5773",
                "target_vertical_crs": "EPSG:5773",
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": "egm96.tif",
                "version": "fixture",
                "source": "fixture-source",
                "sha256": format!("{:x}", digest.finalize()),
                "expected_bytes": grid.len(),
                "coverage": "world",
                "resolution": "15 arc-minute",
                "license": "fixture-license",
                "bundled": true,
                "production_admitted": false,
                "applicable_transformations": ["EGM96_TO_WGS84_ELLIPSOID"]
            }]))
            .expect("manifest JSON"),
        )
        .expect("manifest file");
        let registry = VerticalGridRegistry::load(&root).expect("registry");
        assert_eq!(registry.readiness("EGM96"), VerticalGridReadiness::Ready);
        let error = registry
            .require("EGM96")
            .expect_err("a valid but non-admitted grid must not be production-required");
        assert_eq!(
            error.code().as_str(),
            "VERTICAL_GRID_NOT_PRODUCTION_ADMITTED"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn requested_grid_verification_is_capability_specific_and_cached() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-vertical-grid-lazy-cache-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("test directory");
        let egm96 = b"verified-egm96-grid";
        let egm2008 = b"verified-egm2008-grid";
        fs::write(root.join("egm96.tif"), egm96).expect("EGM96 grid");
        fs::write(root.join("egm2008.tif"), egm2008).expect("EGM2008 grid");
        let digest = |bytes: &[u8]| {
            let mut digest = Sha256::new();
            digest.update(bytes);
            format!("{:x}", digest.finalize())
        };
        let entry = |model: &str, filename: &str, bytes: &[u8]| {
            json!({
                "grid_id": format!("{}-fixture", model.to_ascii_lowercase()),
                "model": model,
                "vertical_crs": if model == "EGM96" { "EPSG:5773" } else { "EPSG:3855" },
                "target_vertical_crs": if model == "EGM96" { "EPSG:5773" } else { "EPSG:3855" },
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": filename,
                "version": "fixture",
                "source": "fixture-source",
                "sha256": digest(bytes),
                "expected_bytes": bytes.len(),
                "coverage": "world",
                "resolution": "fixture",
                "license": "fixture-license",
                "bundled": true,
                "production_admitted": true,
                "applicable_transformations": [format!("{model}_TO_WGS84_ELLIPSOID")]
            })
        };
        fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&json!([
                entry("EGM96", "egm96.tif", egm96),
                entry("EGM2008", "egm2008.tif", egm2008)
            ]))
            .expect("manifest JSON"),
        )
        .expect("manifest file");
        let registry = VerticalGridRegistry::load(&root).expect("registry");

        registry.require("EGM96").expect("requested EGM96 verifies");
        assert_eq!(registry.verified_model_count(), 1);
        registry.require("EGM96").expect("EGM96 cache hit");
        assert_eq!(registry.verified_model_count(), 1);
        registry
            .require("EGM2008")
            .expect("requested EGM2008 verifies");
        assert_eq!(registry.verified_model_count(), 2);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn requested_grid_hashing_fits_the_packaged_windows_main_thread_stack_budget() {
        let root = std::env::temp_dir().join(format!(
            "insar-studio-vertical-grid-stack-budget-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("test directory");
        let grid = b"stack-budget-grid";
        fs::write(root.join("egm96.tif"), grid).expect("grid file");
        let mut digest = Sha256::new();
        digest.update(grid);
        fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&json!([{
                "grid_id": "egm96-stack-budget",
                "model": "EGM96",
                "vertical_crs": "EPSG:5773",
                "target_vertical_crs": "EPSG:5773",
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": "egm96.tif",
                "version": "fixture",
                "source": "fixture-source",
                "sha256": format!("{:x}", digest.finalize()),
                "expected_bytes": grid.len(),
                "coverage": "world",
                "resolution": "fixture",
                "license": "fixture-license",
                "bundled": true,
                "production_admitted": true,
                "applicable_transformations": ["EGM96_TO_WGS84_ELLIPSOID"]
            }]))
            .expect("manifest JSON"),
        )
        .expect("manifest file");
        let registry = VerticalGridRegistry::load(&root).expect("registry");
        let readiness = std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || registry.readiness("EGM96"))
            .expect("bounded-stack verification thread")
            .join()
            .expect("grid verification must not overflow the bounded stack");
        assert_eq!(readiness, VerticalGridReadiness::Ready);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn overlaid_registry_preserves_bundled_egm96_when_egm2008_installed_separately() {
        let base = std::env::temp_dir().join(format!(
            "insar-studio-vertical-grid-overlay-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let bundled = base.join("gis/vertical-grids");
        let user = base.join("vertical-grids");
        fs::create_dir_all(bundled.join("egm96")).expect("bundled dir");
        fs::create_dir_all(user.join("egm2008")).expect("user dir");

        let egm96_bytes = b"II\x2a\x00\x08\x00\x00\x00BUNDLED_EGM96";
        let egm2008_bytes = b"II\x2a\x00\x08\x00\x00\x00USER_EGM2008";
        fs::write(bundled.join("egm96/us_nga_egm96_15.tif"), egm96_bytes).expect("egm96");
        fs::write(user.join("egm2008/us_nga_egm08_25.tif"), egm2008_bytes).expect("egm2008");

        let sha = |b: &[u8]| {
            let mut h = Sha256::new();
            h.update(b);
            format!("{:x}", h.finalize())
        };
        let entry = |model: &str, rel: &str, b: &[u8]| {
            json!({
                "grid_id": format!("{}-global", model.to_ascii_lowercase()),
                "model": model,
                "vertical_crs": if model == "EGM96" { "EPSG:5773" } else { "EPSG:3855" },
                "target_vertical_crs": if model == "EGM96" { "EPSG:5773" } else { "EPSG:3855" },
                "source_horizontal_crs": "EPSG:4326",
                "source_vertical_crs": "EPSG:4979",
                "target_horizontal_crs": "EPSG:4326",
                "direction": "bidirectional",
                "filename": rel,
                "version": "fixture",
                "source": "fixture-source",
                "sha256": sha(b),
                "expected_bytes": b.len(),
                "coverage": "world",
                "resolution": "fixture",
                "license": "public-domain",
                "bundled": true,
                "production_admitted": true,
                "applicable_transformations": [format!("{model}_TO_WGS84_ELLIPSOID")]
            })
        };

        fs::write(
            bundled.join("manifest.json"),
            serde_json::to_vec(&json!([entry(
                "EGM96",
                "egm96/us_nga_egm96_15.tif",
                egm96_bytes
            )]))
            .expect("bundled manifest"),
        )
        .expect("write bundled manifest");
        fs::write(
            user.join("manifest.json"),
            serde_json::to_vec(&json!([entry(
                "EGM2008",
                "egm2008/us_nga_egm08_25.tif",
                egm2008_bytes
            )]))
            .expect("user manifest"),
        )
        .expect("write user manifest");

        let registry =
            VerticalGridRegistry::load_overlaid(&[&user, &bundled]).expect("overlaid registry");
        assert_eq!(registry.roots().len(), 2);
        assert_eq!(
            registry.required_path("EGM96").expect("egm96 path"),
            bundled.join("egm96/us_nga_egm96_15.tif")
        );
        assert_eq!(
            registry.required_path("EGM2008").expect("egm2008 path"),
            user.join("egm2008/us_nga_egm08_25.tif")
        );

        // Priority test: higher-priority override in user root replaces EGM96 without breaking EGM2008.
        let override_egm96 = b"II\x2a\x00\x08\x00\x00\x00OVERRIDE_EGM96";
        fs::create_dir_all(user.join("egm96")).expect("user egm96 dir");
        fs::write(user.join("egm96/us_nga_egm96_15.tif"), override_egm96).expect("override");
        fs::write(
            user.join("manifest.json"),
            serde_json::to_vec(&json!([
                entry("EGM2008", "egm2008/us_nga_egm08_25.tif", egm2008_bytes),
                entry("EGM96", "egm96/us_nga_egm96_15.tif", override_egm96)
            ]))
            .expect("user manifest override"),
        )
        .expect("write user manifest override");
        let overridden =
            VerticalGridRegistry::load_overlaid(&[&user, &bundled]).expect("overridden registry");
        assert_eq!(
            overridden.required_path("EGM96").expect("override path"),
            user.join("egm96/us_nga_egm96_15.tif")
        );
        let _ = fs::remove_dir_all(&base);
    }
}
