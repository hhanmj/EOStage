//! Immutable versioned persistence for unified Agent Code Runner scripts.

use insar_agent::{geo_compute::sha256_hex, script_artifact::*};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    fmt::Display,
    fs::{self, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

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

fn no_sym(root: &Path, target: &Path) -> Result<(), String> {
    let rel = target
        .strip_prefix(root)
        .map_err(|_| "CODE_RUNNER_PATH_ESCAPE".to_owned())?;
    let mut cur = root.to_path_buf();
    is_sym(&cur)?;
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => {
                cur.push(s);
                is_sym(&cur)?;
            }
            Component::CurDir => {}
            _ => return Err("CODE_RUNNER_PATH_ESCAPE".into()),
        }
    }
    Ok(())
}

fn write_atomic(root: &Path, target: &Path, bytes: &[u8]) -> Result<(), String> {
    no_sym(root, target)?;
    let dir = target.parent().ok_or_else(|| io("no parent"))?;
    fs::create_dir_all(dir).map_err(io)?;
    no_sym(root, dir)?;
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
    no_sym(root, target)?;
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        io(e)
    })
}

fn write_json<T: Serialize>(root: &Path, target: &Path, val: &T) -> Result<(), String> {
    write_atomic(root, target, &serde_json::to_vec_pretty(val).map_err(io)?)
}

pub type ScriptBundle = (
    ExecutableScriptArtifact,
    ScriptRevisionSnapshot,
    String,
    Vec<ScriptRevisionSnapshot>,
);
pub struct CodeRunnerStore {
    root: PathBuf,
}

impl CodeRunnerStore {
    pub fn from_workspace_root(ws: &Path) -> Self {
        Self {
            root: ws.join(".eostage").join("code_runner"),
        }
    }

    fn dir(&self, id: &str) -> Result<PathBuf, String> {
        validate_script_id(id).map_err(|e| format!("CODE_RUNNER_INVALID_ID: {e}"))?;
        let d = self.root.join(id);
        no_sym(&self.root, &d)?;
        Ok(d)
    }

    fn rev(&self, id: &str, v: u32) -> Result<(PathBuf, PathBuf), String> {
        ensure(v > 0, "CODE_RUNNER_INVALID_VERSION")?;
        let r = self.dir(id)?.join("revisions");
        let (jp, cp) = (
            r.join(format!("v{v:03}.json")),
            r.join(format!("v{v:03}.code")),
        );
        no_sym(&self.root, &jp)?;
        no_sym(&self.root, &cp)?;
        Ok((jp, cp))
    }

    pub fn list_scripts(&self) -> Result<Vec<ExecutableScriptArtifact>, String> {
        if !self.root.exists() {
            return Ok(vec![]);
        }
        no_sym(&self.root, &self.root)?;
        let mut out: Vec<ExecutableScriptArtifact> = fs::read_dir(&self.root)
            .map_err(io)?
            .flatten()
            .filter_map(|e| {
                let mp = e.path().join("meta.json");
                let ok = e
                    .file_type()
                    .is_ok_and(|ft| !ft.is_symlink() && ft.is_dir())
                    && mp.is_file()
                    && no_sym(&self.root, &mp).is_ok();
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
        no_sym(&self.root, &rev)?;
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
        no_sym(&self.root, &mp)?;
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

    pub fn save_revision(
        &self,
        mut art: ExecutableScriptArtifact,
        code: &str,
        summary: &str,
        by: &str,
        parent: Option<u32>,
    ) -> Result<(ExecutableScriptArtifact, ScriptRevisionSnapshot), String> {
        validate_script_artifact(&art).map_err(|e| format!("CODE_RUNNER_INVALID_ARTIFACT: {e}"))?;
        ensure(
            !code.contains('\0') && code.len() <= art.compute_target.max_script_bytes(),
            "CODE_RUNNER_INVALID_OR_TOO_LARGE",
        )?;
        let prev = self
            .list_revisions(&art.script_id)?
            .last()
            .map_or(0, |r| r.version);
        let ver = prev.saturating_add(1);
        let (jp, cp) = self.rev(&art.script_id, ver)?;
        ensure(
            !jp.exists() && !cp.exists(),
            "CODE_RUNNER_IMMUTABLE_CONFLICT",
        )?;
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let sha = sha256_hex(code.as_bytes());
        let snap = ScriptRevisionSnapshot {
            script_id: art.script_id.clone(),
            version: ver,
            parent_version: parent.or_else(|| (prev > 0).then_some(prev)),
            sha256: sha.clone(),
            size_bytes: code.len() as u64,
            line_count: code.lines().count(),
            created_at_utc: now.clone(),
            created_by: by.trim().into(),
            change_summary: summary.trim().into(),
            parameters: art.parameters.clone(),
        };
        if art.created_at_utc.trim().is_empty() {
            art.created_at_utc = now.clone();
        }
        (art.updated_at_utc, art.current_version, art.current_sha256) = (now, ver, sha);
        write_atomic(&self.root, &cp, code.as_bytes())?;
        write_json(&self.root, &jp, &snap)?;
        write_json(
            &self.root,
            &self.dir(&art.script_id)?.join("meta.json"),
            &art,
        )?;
        Ok((art, snap))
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
        reason: Option<&str>,
    ) -> Result<(ExecutableScriptArtifact, ScriptRevisionSnapshot), String> {
        let (mut art, snap, code, _) = self.get_script(id, Some(v))?;
        art.parameters = snap.parameters;
        let msg = reason.map(str::trim).filter(|s| !s.is_empty()).map_or_else(
            || format!("rollback to v{v:03}"),
            |r| format!("rollback to v{v:03}: {r}"),
        );
        self.save_revision(art, &code, &msg, "user_rollback", Some(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn revisions_diff_rollback_and_security_guards() {
        let ws = std::env::temp_dir().join(format!("eostage-cr-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        let mk = |id: &str, t: &str| -> ExecutableScriptArtifact {
            serde_json::from_value(json!({"script_id":id,"workspace_id":"ws","title":"T","compute_target":t,"script_rel_path":"s.py","output_zone_w":{"workspace_id":"ws","relative_output_dir":"scratch"}})).unwrap()
        };
        let s = CodeRunnerStore::from_workspace_root(&ws);
        let (a1, s1) = s
            .save_revision(
                mk("ndvi", "local_python_geo_compute"),
                "x = 1\n",
                "i",
                "agent",
                None,
            )
            .unwrap();
        let (_, s2) = s
            .save_revision(a1, "x = 2\ny = 3\n", "e", "user", None)
            .unwrap();
        let d = s.get_version_diff("ndvi", 1, 2).unwrap();
        let (a3, s3) = s.rollback("ndvi", 1, Some("rev")).unwrap();
        let (_, _, v2, revs) = s.get_script("ndvi", Some(2)).unwrap();
        assert_eq!(
            (s1.version, s2.version, d.added_lines, d.removed_lines),
            (1, 2, 2, 1)
        );
        assert_eq!(
            (
                a3.current_version,
                s3.version,
                s3.parent_version,
                v2.as_str(),
                revs.len()
            ),
            (3, 3, Some(1), "x = 2\ny = 3\n", 3)
        );
        assert!(s.get_script("../escape", None).is_err());
        assert!(s
            .save_revision(
                mk("big", "cloud_gee"),
                &"a".repeat(MAX_CLOUD_GEE_SCRIPT_BYTES + 1),
                "b",
                "u",
                None
            )
            .is_err());
        #[cfg(unix)]
        {
            let out = std::env::temp_dir().join(format!("eostage-cr-out-{}", std::process::id()));
            let _ = fs::create_dir_all(&out);
            std::os::unix::fs::symlink(&out, ws.join(".eostage/code_runner/sym_id")).unwrap();
            assert!(s
                .save_revision(
                    mk("sym_id", "local_python_geo_compute"),
                    "x = 1\n",
                    "s",
                    "u",
                    None
                )
                .is_err());
            let _ = fs::remove_dir_all(&out);
        }
        let _ = fs::remove_dir_all(&ws);
    }
}
