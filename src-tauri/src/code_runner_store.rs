//! Immutable versioned persistence for unified Agent Code Runner scripts.

use insar_agent::{
    geo_compute::{sha256_hex, GeoComputeStatus},
    script_artifact::*,
};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    fmt::Display,
    fs::{self, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        LazyLock, Mutex,
    },
};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static STORE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn io(e: impl Display) -> String {
    format!("CODE_RUNNER_IO: {e}")
}

fn ensure(ok: bool, msg: &str) -> Result<(), String> {
    ok.then_some(()).ok_or_else(|| msg.into())
}

fn rd<T: DeserializeOwned>(p: &Path) -> Result<T, String> {
    serde_json::from_str(&fs::read_to_string(p).map_err(io)?).map_err(io)
}

fn is_sym(p: &Path) -> Result<(), String> {
    ensure(
        !fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()),
        "CODE_RUNNER_SYMLINK_REJECTED",
    )
}

/// Validates that every path component from `ws_root` down to `target` is free of symlinks
/// and that the deepest existing ancestor canonicalizes inside `canonicalize(ws_root)`.
fn no_sym_under_workspace(ws_root: &Path, target: &Path) -> Result<(), String> {
    let rel = target
        .strip_prefix(ws_root)
        .map_err(|_| "CODE_RUNNER_PATH_ESCAPE".to_owned())?;
    let mut cur = ws_root.to_path_buf();
    is_sym(&cur)?;
    let ws_canon = fs::canonicalize(ws_root).map_err(io)?;
    let mut deepest_existing = cur.clone();
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => {
                cur.push(s);
                is_sym(&cur)?;
                if cur.exists() {
                    deepest_existing = cur.clone();
                }
            }
            Component::CurDir => {}
            _ => return Err("CODE_RUNNER_PATH_ESCAPE".into()),
        }
    }
    let existing_canon = fs::canonicalize(&deepest_existing).map_err(io)?;
    ensure(
        existing_canon.starts_with(&ws_canon),
        "CODE_RUNNER_PATH_ESCAPE",
    )
}

fn write_atomic(ws_root: &Path, target: &Path, bytes: &[u8]) -> Result<(), String> {
    no_sym_under_workspace(ws_root, target)?;
    let dir = target.parent().ok_or_else(|| io("no parent"))?;
    fs::create_dir_all(dir).map_err(io)?;
    no_sym_under_workspace(ws_root, dir)?;
    let tmp = dir.join(format!(
        ".tmp-{}-{}.part",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let res = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(bytes).and_then(|_| f.sync_all()));
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(io(e));
    }
    no_sym_under_workspace(ws_root, target)?;
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        io(e)
    })
}

fn write_json<T: Serialize>(ws_root: &Path, target: &Path, val: &T) -> Result<(), String> {
    write_atomic(
        ws_root,
        target,
        &serde_json::to_vec_pretty(val).map_err(io)?,
    )
}

pub type ScriptBundle = (
    ExecutableScriptArtifact,
    ScriptRevisionSnapshot,
    String,
    Vec<ScriptRevisionSnapshot>,
);

pub struct CodeRunnerStore {
    ws_root: PathBuf,
    root: PathBuf,
}

impl CodeRunnerStore {
    pub fn from_workspace_root(ws: &Path) -> Self {
        Self {
            ws_root: ws.to_path_buf(),
            root: ws.join(".eostage").join("code_runner"),
        }
    }

    pub fn workspace_root(&self) -> &Path {
        &self.ws_root
    }

    fn dir(&self, id: &str) -> Result<PathBuf, String> {
        validate_script_id(id).map_err(|e| format!("CODE_RUNNER_INVALID_ID: {e}"))?;
        let d = self.root.join(id);
        no_sym_under_workspace(&self.ws_root, &d)?;
        Ok(d)
    }

    fn rev(&self, id: &str, v: u32) -> Result<(PathBuf, PathBuf), String> {
        ensure(v > 0, "CODE_RUNNER_INVALID_VERSION")?;
        let r = self.dir(id)?.join("revisions");
        let (jp, cp) = (
            r.join(format!("v{v:03}.json")),
            r.join(format!("v{v:03}.code")),
        );
        no_sym_under_workspace(&self.ws_root, &jp)?;
        no_sym_under_workspace(&self.ws_root, &cp)?;
        Ok((jp, cp))
    }

    pub fn list_scripts(&self) -> Result<Vec<ExecutableScriptArtifact>, String> {
        if !self.root.exists() {
            return Ok(vec![]);
        }
        no_sym_under_workspace(&self.ws_root, &self.root)?;
        let mut out: Vec<ExecutableScriptArtifact> = fs::read_dir(&self.root)
            .map_err(io)?
            .flatten()
            .filter_map(|e| {
                let mp = e.path().join("meta.json");
                let ok = e
                    .file_type()
                    .is_ok_and(|ft| !ft.is_symlink() && ft.is_dir())
                    && mp.is_file()
                    && no_sym_under_workspace(&self.ws_root, &mp).is_ok();
                ok.then(|| rd(&mp).ok()).flatten()
            })
            .collect();
        out.sort_by(|a, b| {
            b.updated_at_utc
                .cmp(&a.updated_at_utc)
                .then_with(|| a.script_id.cmp(&b.script_id))
        });
        Ok(out)
    }

    pub fn list_revisions(&self, id: &str) -> Result<Vec<ScriptRevisionSnapshot>, String> {
        let rev = self.dir(id)?.join("revisions");
        if !rev.exists() {
            return Ok(vec![]);
        }
        no_sym_under_workspace(&self.ws_root, &rev)?;
        let mut snaps: Vec<ScriptRevisionSnapshot> = fs::read_dir(&rev)
            .map_err(io)?
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                (e.file_type()
                    .is_ok_and(|ft| !ft.is_symlink() && ft.is_file())
                    && p.extension().and_then(|s| s.to_str()) == Some("json"))
                .then(|| rd(&p))
            })
            .collect::<Result<_, _>>()?;
        snaps.sort_by_key(|s| s.version);
        Ok(snaps)
    }

    pub fn get_script(&self, id: &str, ver: Option<u32>) -> Result<ScriptBundle, String> {
        let mp = self.dir(id)?.join("meta.json");
        ensure(mp.is_file(), "CODE_RUNNER_NOT_FOUND")?;
        no_sym_under_workspace(&self.ws_root, &mp)?;
        let art: ExecutableScriptArtifact = rd(&mp)?;
        let (jp, cp) = self.rev(id, ver.unwrap_or(art.current_version))?;
        ensure(
            jp.is_file() && cp.is_file(),
            "CODE_RUNNER_VERSION_NOT_FOUND",
        )?;
        Ok((
            art,
            rd(&jp)?,
            fs::read_to_string(&cp).map_err(io)?,
            self.list_revisions(id)?,
        ))
    }

    fn save_revision_locked(
        &self,
        mut art: ExecutableScriptArtifact,
        code: &str,
        source: ScriptRevisionSource,
        parent: Option<u32>,
    ) -> Result<(ExecutableScriptArtifact, ScriptRevisionSnapshot), String> {
        validate_script_artifact(&art).map_err(|e| format!("CODE_RUNNER_INVALID_ARTIFACT: {e}"))?;
        ensure(
            !code.contains('\0') && code.len() <= art.target.max_script_bytes(),
            "CODE_RUNNER_INVALID_OR_TOO_LARGE",
        )?;
        let prev = self
            .list_revisions(&art.script_id)?
            .last()
            .map_or(0, |r| r.version);
        let diff_summary = if prev > 0 {
            let (_, prev_cp) = self.rev(&art.script_id, prev)?;
            fs::read_to_string(&prev_cp).ok().map(|old_code| {
                let d = compute_line_diff(&old_code, code);
                ScriptRevisionDiffSummary {
                    added_lines: d.added_lines,
                    removed_lines: d.removed_lines,
                }
            })
        } else {
            None
        };
        let ver = prev.saturating_add(1);
        let (jp, cp) = self.rev(&art.script_id, ver)?;
        ensure(
            !jp.exists() && !cp.exists(),
            "CODE_RUNNER_IMMUTABLE_CONFLICT",
        )?;
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let sha = sha256_hex(code.as_bytes());
        let snap = ScriptRevisionSnapshot {
            version: ver,
            parent_version: parent.or_else(|| (prev > 0).then_some(prev)),
            source,
            script_sha256: sha,
            byte_len: code.len() as u64,
            line_count: code.lines().count(),
            parameters_snapshot: art.parameters.clone(),
            created_at_utc: now.clone(),
            run_id: None,
            run_status: None,
            duration_ms: None,
            diff_summary,
        };
        if art.schema_version == 0 {
            art.schema_version = 1;
        }
        if art.created_at_utc.trim().is_empty() {
            art.created_at_utc = now.clone();
        }
        art.updated_at_utc = now;
        art.current_version = ver;
        write_atomic(&self.ws_root, &cp, code.as_bytes())?;
        write_json(&self.ws_root, &jp, &snap)?;
        write_json(
            &self.ws_root,
            &self.dir(&art.script_id)?.join("meta.json"),
            &art,
        )?;
        // Sync workspace script copy safely under validated relative path.
        let norm_rel = validate_script_rel_path_for_target(&art.script_rel_path, &art.target)
            .map_err(|e| format!("CODE_RUNNER_INVALID_ARTIFACT: {e}"))?;
        let ws_script_path = self.ws_root.join(norm_rel);
        write_atomic(&self.ws_root, &ws_script_path, code.as_bytes())?;
        Ok((art, snap))
    }

    pub fn save_revision(
        &self,
        art: ExecutableScriptArtifact,
        code: &str,
        source: ScriptRevisionSource,
        parent: Option<u32>,
    ) -> Result<(ExecutableScriptArtifact, ScriptRevisionSnapshot), String> {
        let _guard = STORE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.save_revision_locked(art, code, source, parent)
    }

    pub fn record_run_result(
        &self,
        id: &str,
        version: u32,
        run_id: &str,
        status: GeoComputeStatus,
        duration_ms: u64,
    ) -> Result<(), String> {
        let _guard = STORE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mp = self.dir(id)?.join("meta.json");
        ensure(mp.is_file(), "CODE_RUNNER_NOT_FOUND")?;
        no_sym_under_workspace(&self.ws_root, &mp)?;
        let mut art: ExecutableScriptArtifact = rd(&mp)?;
        art.last_run_id = Some(run_id.to_owned());
        art.last_run_status = Some(status);
        art.updated_at_utc = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        write_json(&self.ws_root, &mp, &art)?;

        let (jp, _) = self.rev(id, version)?;
        if jp.is_file() {
            let mut snap: ScriptRevisionSnapshot = rd(&jp)?;
            snap.run_id = Some(run_id.to_owned());
            snap.run_status = Some(status);
            snap.duration_ms = Some(duration_ms);
            write_json(&self.ws_root, &jp, &snap)?;
        }
        Ok(())
    }

    pub fn get_version_diff(&self, id: &str, f: u32, t: u32) -> Result<LineDiffResult, String> {
        let ((_, fp), (_, tp)) = (self.rev(id, f)?, self.rev(id, t)?);
        ensure(
            fp.is_file() && tp.is_file(),
            "CODE_RUNNER_VERSION_NOT_FOUND",
        )?;
        Ok(compute_line_diff(
            &fs::read_to_string(&fp).map_err(io)?,
            &fs::read_to_string(&tp).map_err(io)?,
        ))
    }

    pub fn rollback(
        &self,
        id: &str,
        v: u32,
    ) -> Result<(ExecutableScriptArtifact, ScriptRevisionSnapshot, String), String> {
        let _guard = STORE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut art, snap, code, _) = self.get_script(id, Some(v))?;
        art.parameters = snap.parameters_snapshot;
        let (new_art, new_snap) =
            self.save_revision_locked(art, &code, ScriptRevisionSource::Rollback, Some(v))?;
        Ok((new_art, new_snap, code))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn revisions_diff_rollback_writeback_and_ancestor_symlink_guards() {
        let ws = std::env::temp_dir().join(format!("eostage-cr-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        let mk_local = |id: &str| -> ExecutableScriptArtifact {
            serde_json::from_value(json!({
                "schema_version": 1,
                "script_id": id,
                "title": "NDVI",
                "session_id": "sess-1",
                "target": {"kind": "local_python_geo_compute", "env_name": "base", "network_policy": "deny"},
                "script_rel_path": format!("scripts/{id}.py"),
                "zone_w_output": {"workspace_id": "ws", "output_rel_dir": format!("outputs/code_runs/{id}"), "expected_layers": []}
            }))
            .unwrap()
        };
        let mk_gee = |id: &str| -> ExecutableScriptArtifact {
            serde_json::from_value(json!({
                "schema_version": 1,
                "script_id": id,
                "title": "GEE",
                "session_id": "sess-1",
                "target": {"kind": "cloud_gee", "language": "python", "bbox": [117.0, 31.0, 118.0, 32.0]},
                "script_rel_path": format!("scripts/gee/{id}.py"),
                "zone_w_output": {"workspace_id": "ws", "output_rel_dir": format!("outputs/code_runs/{id}"), "expected_layers": []}
            }))
            .unwrap()
        };
        let s = CodeRunnerStore::from_workspace_root(&ws);
        let (a1, s1) = s
            .save_revision(
                mk_local("ndvi"),
                "x = 1\n",
                ScriptRevisionSource::AgentGenerated,
                None,
            )
            .unwrap();
        assert_eq!(
            fs::read_to_string(ws.join("scripts/ndvi.py")).unwrap(),
            "x = 1\n"
        );
        let (_, s2) = s
            .save_revision(a1, "x = 2\ny = 3\n", ScriptRevisionSource::UserEdited, None)
            .unwrap();
        assert_eq!(
            s2.diff_summary,
            Some(ScriptRevisionDiffSummary {
                added_lines: 2,
                removed_lines: 1
            })
        );
        s.record_run_result("ndvi", 2, "cr-run-2", GeoComputeStatus::Failed, 450)
            .unwrap();
        let d = s.get_version_diff("ndvi", 1, 2).unwrap();
        let (a3, s3, code3) = s.rollback("ndvi", 1).unwrap();
        let (art_after, snap2, v2, revs) = s.get_script("ndvi", Some(2)).unwrap();
        assert_eq!(
            (s1.version, s2.version, d.added_lines, d.removed_lines),
            (1, 2, 2, 1)
        );
        assert_eq!(
            (
                a3.current_version,
                s3.version,
                s3.parent_version,
                s3.source,
                code3.as_str(),
                v2.as_str(),
                revs.len()
            ),
            (
                3,
                3,
                Some(1),
                ScriptRevisionSource::Rollback,
                "x = 1\n",
                "x = 2\ny = 3\n",
                3
            )
        );
        assert_eq!(art_after.last_run_id.as_deref(), Some("cr-run-2"));
        assert_eq!(art_after.last_run_status, Some(GeoComputeStatus::Failed));
        assert_eq!(snap2.run_status, Some(GeoComputeStatus::Failed));
        assert_eq!(snap2.duration_ms, Some(450));
        assert_eq!(
            fs::read_to_string(ws.join("scripts/ndvi.py")).unwrap(),
            "x = 1\n"
        );
        assert!(s.get_script("../escape", None).is_err());
        assert!(s
            .save_revision(
                mk_gee("big"),
                &"a".repeat(MAX_CLOUD_GEE_SCRIPT_BYTES + 1),
                ScriptRevisionSource::UserEdited,
                None
            )
            .is_err());
        #[cfg(unix)]
        {
            // Direct script_id symlink rejected
            let out = std::env::temp_dir().join(format!("eostage-cr-out-{}", std::process::id()));
            let _ = fs::create_dir_all(&out);
            std::os::unix::fs::symlink(&out, ws.join(".eostage/code_runner/sym_id")).unwrap();
            assert!(s
                .save_revision(
                    mk_local("sym_id"),
                    "x = 1\n",
                    ScriptRevisionSource::UserEdited,
                    None
                )
                .is_err());
            // Ancestor `.eostage` symlink rejected
            let ws_sym =
                std::env::temp_dir().join(format!("eostage-cr-sym-{}", std::process::id()));
            let _ = fs::remove_dir_all(&ws_sym);
            fs::create_dir_all(&ws_sym).unwrap();
            std::os::unix::fs::symlink(&out, ws_sym.join(".eostage")).unwrap();
            let s_sym = CodeRunnerStore::from_workspace_root(&ws_sym);
            assert!(s_sym
                .save_revision(
                    mk_local("esc"),
                    "x = 1\n",
                    ScriptRevisionSource::UserEdited,
                    None
                )
                .is_err());
            let _ = fs::remove_dir_all(&ws_sym);
            let _ = fs::remove_dir_all(&out);
        }
        let _ = fs::remove_dir_all(&ws);
    }
}
