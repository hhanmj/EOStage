use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

const PREFS_FILENAME: &str = "desktop_ui_prefs.v1.json";
const ACCOUNT_CACHE_FILENAME: &str = "eostage-account.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DesktopOnboardingState {
    pub completed: bool,
    pub source: String,
    pub returning_user: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DesktopUiPrefsFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    onboarding_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    onboarding_completed_at: Option<String>,
    #[serde(default)]
    diagnostics_upload_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_resource_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_download_dir: Option<String>,
}

fn default_version() -> u32 {
    1
}

impl Default for DesktopUiPrefsFile {
    fn default() -> Self {
        Self {
            version: 1,
            onboarding_completed: false,
            onboarding_completed_at: None,
            diagnostics_upload_enabled: false,
            active_resource_id: None,
            last_download_dir: None,
        }
    }
}

fn prefs_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(PREFS_FILENAME)
}

fn read_prefs_file(path: &Path) -> Option<DesktopUiPrefsFile> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<DesktopUiPrefsFile>(&raw).ok()
}

fn write_prefs_file_atomic(app_data_dir: &Path, prefs: &DesktopUiPrefsFile) -> Result<(), String> {
    std::fs::create_dir_all(app_data_dir).map_err(|err| format!("创建桌面配置目录失败: {err}"))?;
    let path = prefs_path(app_data_dir);
    let tmp = app_data_dir.join(format!(
        ".{PREFS_FILENAME}.{}.{}.tmp",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let payload =
        serde_json::to_vec_pretty(prefs).map_err(|err| format!("序列化桌面偏好配置失败: {err}"))?;
    {
        let mut file =
            std::fs::File::create(&tmp).map_err(|err| format!("写入临时偏好文件失败: {err}"))?;
        file.write_all(&payload)
            .map_err(|err| format!("写入偏好数据失败: {err}"))?;
        let _ = file.sync_all();
    }
    if let Err(err) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("保存桌面偏好配置失败: {err}"));
    }
    Ok(())
}

/// Detect returning-user state strictly within `app_data_dir` (never OS Keychain
/// or global directories outside the profile root).
fn has_local_returning_user_artifacts(app_data_dir: &Path, has_existing_tasks: bool) -> bool {
    if has_existing_tasks {
        return true;
    }
    if app_data_dir
        .join("agent")
        .join(ACCOUNT_CACHE_FILENAME)
        .is_file()
    {
        return true;
    }
    let sessions_dir = app_data_dir.join("agent").join("sessions");
    if let Ok(entries) = std::fs::read_dir(&sessions_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && p.join("session.json").is_file() {
                return true;
            }
        }
    }
    false
}

pub fn get_desktop_onboarding_state(
    app_data_dir: &Path,
    has_existing_tasks: bool,
) -> DesktopOnboardingState {
    let path = prefs_path(app_data_dir);
    if let Some(prefs) = read_prefs_file(&path) {
        return DesktopOnboardingState {
            completed: prefs.onboarding_completed,
            source: "prefs_file".to_owned(),
            returning_user: false,
        };
    }

    if has_local_returning_user_artifacts(app_data_dir, has_existing_tasks) {
        let prefs = DesktopUiPrefsFile {
            version: 1,
            onboarding_completed: true,
            onboarding_completed_at: Some(chrono::Utc::now().to_rfc3339()),
            diagnostics_upload_enabled: false,
            active_resource_id: None,
            last_download_dir: None,
        };
        let _ = write_prefs_file_atomic(app_data_dir, &prefs);
        return DesktopOnboardingState {
            completed: true,
            source: "returning_user".to_owned(),
            returning_user: true,
        };
    }

    DesktopOnboardingState {
        completed: false,
        source: "default".to_owned(),
        returning_user: false,
    }
}

pub fn set_desktop_onboarding_completed(
    app_data_dir: &Path,
    completed: bool,
) -> Result<DesktopOnboardingState, String> {
    let mut prefs = read_prefs_file(&prefs_path(app_data_dir)).unwrap_or_default();
    prefs.version = 1;
    prefs.onboarding_completed = completed;
    prefs.onboarding_completed_at = completed.then(|| chrono::Utc::now().to_rfc3339());
    write_prefs_file_atomic(app_data_dir, &prefs)?;
    Ok(DesktopOnboardingState {
        completed,
        source: "prefs_file".to_owned(),
        returning_user: false,
    })
}

pub fn get_diagnostics_upload_enabled(app_data_dir: &Path) -> bool {
    read_prefs_file(&prefs_path(app_data_dir))
        .map(|prefs| prefs.diagnostics_upload_enabled)
        .unwrap_or(false)
}

pub fn set_diagnostics_upload_enabled(app_data_dir: &Path, enabled: bool) -> Result<bool, String> {
    let mut prefs = read_prefs_file(&prefs_path(app_data_dir)).unwrap_or_default();
    prefs.version = 1;
    prefs.diagnostics_upload_enabled = enabled;
    write_prefs_file_atomic(app_data_dir, &prefs)?;
    Ok(enabled)
}

fn validate_active_resource_id(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
    {
        return Err("无效的数据源标识".to_owned());
    }
    Ok(Some(trimmed.to_owned()))
}

pub fn get_active_resource_id(app_data_dir: &Path) -> Option<String> {
    let raw = read_prefs_file(&prefs_path(app_data_dir))?.active_resource_id?;
    validate_active_resource_id(&raw).ok().flatten()
}

pub fn set_active_resource_id(
    app_data_dir: &Path,
    resource_id: &str,
    has_existing_tasks: bool,
) -> Result<Option<String>, String> {
    let normalized = validate_active_resource_id(resource_id)?;
    let path = prefs_path(app_data_dir);
    let mut prefs = match read_prefs_file(&path) {
        Some(existing) => existing,
        None => {
            let returning = has_local_returning_user_artifacts(app_data_dir, has_existing_tasks);
            DesktopUiPrefsFile {
                version: 1,
                onboarding_completed: returning,
                onboarding_completed_at: returning.then(|| chrono::Utc::now().to_rfc3339()),
                diagnostics_upload_enabled: false,
                active_resource_id: None,
                last_download_dir: None,
            }
        }
    };
    prefs.version = 1;
    prefs.active_resource_id = normalized.clone();
    write_prefs_file_atomic(app_data_dir, &prefs)?;
    Ok(normalized)
}

fn strip_windows_verbatim_prefix_normalized(norm: &str) -> String {
    if let Some(rest) = norm.strip_prefix("//?/unc/") {
        format!("//{rest}")
    } else if let Some(rest) = norm.strip_prefix("//?/") {
        rest.to_owned()
    } else {
        norm.to_owned()
    }
}

fn is_temporary_system_download_path(raw: &str) -> bool {
    let raw_norm = raw.trim().replace('\\', "/").to_ascii_lowercase();
    let norm = strip_windows_verbatim_prefix_normalized(&raw_norm);
    norm == "/tmp"
        || norm.starts_with("/tmp/")
        || norm == "/private/tmp"
        || norm.starts_with("/private/tmp/")
        || norm == "/var/tmp"
        || norm.starts_with("/var/tmp/")
        || norm.starts_with("/var/folders/")
        || norm.starts_with("/private/var/folders/")
        || norm.ends_with("/appdata/local/temp")
        || norm.contains("/appdata/local/temp/")
        || norm == "c:/windows/temp"
        || norm.starts_with("c:/windows/temp/")
}

fn collect_temp_dir_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_with_canonical = |candidate: PathBuf| {
        if let Ok(canon) = std::fs::canonicalize(&candidate) {
            if !roots.contains(&canon) {
                roots.push(canon);
            }
        }
        if !roots.contains(&candidate) {
            roots.push(candidate);
        }
    };
    push_with_canonical(std::env::temp_dir());
    #[cfg(unix)]
    {
        for raw in ["/tmp", "/private/tmp", "/var/tmp"] {
            push_with_canonical(PathBuf::from(raw));
        }
    }
    roots
}

fn canonical_is_under_temp(
    canonical_path: &Path,
    temp_roots: &[PathBuf],
    enforce_lexical_temp_check: bool,
) -> bool {
    if enforce_lexical_temp_check {
        let as_text = canonical_path.to_string_lossy();
        if is_temporary_system_download_path(&as_text) {
            return true;
        }
    }
    temp_roots.iter().any(|root| {
        if let Ok(canon_root) = std::fs::canonicalize(root) {
            if canonical_path.starts_with(&canon_root) {
                return true;
            }
        }
        canonical_path.starts_with(root)
    })
}

fn display_canonical_path(canonical: &Path) -> String {
    let text = canonical.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            if stripped.len() >= 3 && stripped.as_bytes()[1] == b':' {
                return stripped.to_owned();
            }
        }
    }
    text.into_owned()
}

fn validate_and_canonicalize_last_download_dir_with(
    raw: &str,
    temp_roots: &[PathBuf],
    enforce_lexical_temp_check: bool,
) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > 4096 || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("无效的下载目录路径".to_owned());
    }
    if !Path::new(trimmed).is_absolute() {
        return Err("下载目录必须是绝对路径".to_owned());
    }
    if enforce_lexical_temp_check && is_temporary_system_download_path(trimmed) {
        return Err("不能将系统临时目录设为下载目录".to_owned());
    }
    let canonical =
        std::fs::canonicalize(trimmed).map_err(|_| "下载目录不存在或无法访问".to_owned())?;
    if !canonical.is_dir() {
        return Err("下载目录必须是文件夹，不能是文件".to_owned());
    }
    if canonical_is_under_temp(&canonical, temp_roots, enforce_lexical_temp_check) {
        return Err("不能将系统临时目录设为下载目录".to_owned());
    }
    let resolved = display_canonical_path(&canonical);
    if resolved.chars().count() > 4096 || resolved.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("无效的下载目录路径".to_owned());
    }
    Ok(Some(resolved))
}

fn get_last_download_dir_with_roots(
    app_data_dir: &Path,
    temp_roots: &[PathBuf],
    enforce_lexical_temp_check: bool,
) -> Option<String> {
    let raw = read_prefs_file(&prefs_path(app_data_dir))?.last_download_dir?;
    validate_and_canonicalize_last_download_dir_with(&raw, temp_roots, enforce_lexical_temp_check)
        .ok()
        .flatten()
}

pub fn get_last_download_dir(app_data_dir: &Path) -> Option<String> {
    let temp_roots = collect_temp_dir_roots();
    get_last_download_dir_with_roots(app_data_dir, &temp_roots, true)
}

fn set_last_download_dir_with_roots(
    app_data_dir: &Path,
    raw_dir: &str,
    has_existing_tasks: bool,
    temp_roots: &[PathBuf],
    enforce_lexical_temp_check: bool,
) -> Result<Option<String>, String> {
    let normalized = validate_and_canonicalize_last_download_dir_with(
        raw_dir,
        temp_roots,
        enforce_lexical_temp_check,
    )?;
    let path = prefs_path(app_data_dir);
    let mut prefs = match read_prefs_file(&path) {
        Some(existing) => existing,
        None => {
            let returning = has_local_returning_user_artifacts(app_data_dir, has_existing_tasks);
            DesktopUiPrefsFile {
                version: 1,
                onboarding_completed: returning,
                onboarding_completed_at: returning.then(|| chrono::Utc::now().to_rfc3339()),
                diagnostics_upload_enabled: false,
                active_resource_id: None,
                last_download_dir: None,
            }
        }
    };
    prefs.version = 1;
    prefs.last_download_dir = normalized.clone();
    write_prefs_file_atomic(app_data_dir, &prefs)?;
    Ok(normalized)
}

pub fn set_last_download_dir(
    app_data_dir: &Path,
    raw_dir: &str,
    has_existing_tasks: bool,
) -> Result<Option<String>, String> {
    let temp_roots = collect_temp_dir_roots();
    set_last_download_dir_with_roots(app_data_dir, raw_dir, has_existing_tasks, &temp_roots, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_app_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "insar-desktop-ui-prefs-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp app_data_dir");
        dir
    }

    #[test]
    fn fresh_app_dir_starts_uncompleted_and_persists_completion_across_reload() {
        let dir = temp_app_dir("fresh");
        let initial = get_desktop_onboarding_state(&dir, false);
        assert!(!initial.completed);
        assert_eq!(initial.source, "default");
        assert!(!initial.returning_user);

        let saved = set_desktop_onboarding_completed(&dir, true).expect("save onboarding state");
        assert!(saved.completed);
        assert_eq!(saved.source, "prefs_file");

        let reloaded = get_desktop_onboarding_state(&dir, false);
        assert!(reloaded.completed);
        assert_eq!(reloaded.source, "prefs_file");
        assert!(!reloaded.returning_user);

        let reset = set_desktop_onboarding_completed(&dir, false).expect("reset onboarding state");
        assert!(!reset.completed);
        let reloaded_reset = get_desktop_onboarding_state(&dir, true);
        assert!(!reloaded_reset.completed);
        assert_eq!(reloaded_reset.source, "prefs_file");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn returning_user_session_or_account_cache_or_tasks_auto_completes_within_app_dir() {
        let dir_sessions = temp_app_dir("sessions");
        let sdir = dir_sessions.join("agent").join("sessions").join("s1");
        std::fs::create_dir_all(&sdir).unwrap();
        std::fs::write(sdir.join("session.json"), "{}").unwrap();
        let st_sessions = get_desktop_onboarding_state(&dir_sessions, false);
        assert!(st_sessions.completed);
        assert!(st_sessions.returning_user);
        assert_eq!(st_sessions.source, "returning_user");
        // Auto-persisted to prefs file so later reads hit prefs_file
        assert_eq!(
            get_desktop_onboarding_state(&dir_sessions, false).source,
            "prefs_file"
        );
        let _ = std::fs::remove_dir_all(&dir_sessions);

        let dir_acct = temp_app_dir("account");
        std::fs::create_dir_all(dir_acct.join("agent")).unwrap();
        std::fs::write(dir_acct.join("agent").join(ACCOUNT_CACHE_FILENAME), "{}").unwrap();
        let st_acct = get_desktop_onboarding_state(&dir_acct, false);
        assert!(st_acct.completed);
        assert!(st_acct.returning_user);
        let _ = std::fs::remove_dir_all(&dir_acct);

        let dir_tasks = temp_app_dir("tasks");
        let st_tasks = get_desktop_onboarding_state(&dir_tasks, true);
        assert!(st_tasks.completed);
        assert!(st_tasks.returning_user);
        let _ = std::fs::remove_dir_all(&dir_tasks);
    }

    #[test]
    fn diagnostics_upload_defaults_false_and_persists_independently() {
        let dir = temp_app_dir("diag-pref");
        assert!(!get_diagnostics_upload_enabled(&dir));
        set_desktop_onboarding_completed(&dir, true).unwrap();
        assert!(!get_diagnostics_upload_enabled(&dir));

        assert!(set_diagnostics_upload_enabled(&dir, true).unwrap());
        assert!(get_diagnostics_upload_enabled(&dir));
        assert!(get_desktop_onboarding_state(&dir, false).completed);

        assert!(!set_diagnostics_upload_enabled(&dir, false).unwrap());
        assert!(!get_diagnostics_upload_enabled(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_resource_id_persists_and_preserves_returning_user_onboarding() {
        let dir = temp_app_dir("active-resource");
        assert_eq!(get_active_resource_id(&dir), None);

        // Simulate returning user artifact existing before prefs file is created
        std::fs::create_dir_all(dir.join("agent")).unwrap();
        std::fs::write(dir.join("agent").join(ACCOUNT_CACHE_FILENAME), "{}").unwrap();

        let saved = set_active_resource_id(&dir, "science.landsat.c2-l2.v1", false)
            .expect("save active resource id");
        assert_eq!(saved.as_deref(), Some("science.landsat.c2-l2.v1"));
        assert_eq!(
            get_active_resource_id(&dir).as_deref(),
            Some("science.landsat.c2-l2.v1")
        );

        let onboarding = get_desktop_onboarding_state(&dir, false);
        assert!(onboarding.completed);

        assert!(set_active_resource_id(&dir, "bad/path", false).is_err());
        assert_eq!(
            get_active_resource_id(&dir).as_deref(),
            Some("science.landsat.c2-l2.v1")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_download_dir_validates_canonicalizes_and_rejects_files_temp_aliases_and_missing_dirs() {
        let dir = temp_app_dir("last-download-dir");
        let sandbox = temp_app_dir("last-download-sandbox");
        let real_target = sandbox.join("campaign_a");
        let sub_dir = sandbox.join("sub");
        let fake_temp = sandbox.join("fake_tmp");
        let regular_file = sandbox.join("not_a_dir.txt");
        std::fs::create_dir_all(&real_target).unwrap();
        std::fs::create_dir_all(&sub_dir).unwrap();
        std::fs::create_dir_all(&fake_temp).unwrap();
        std::fs::write(&regular_file, b"hello").unwrap();

        let fake_temp_roots = vec![std::fs::canonicalize(&fake_temp).unwrap()];
        let canon_target = display_canonical_path(&std::fs::canonicalize(&real_target).unwrap());

        assert_eq!(get_last_download_dir(&dir), None);

        // Production validator rejects temporary, relative, dot-alias into /tmp, and regular files
        assert!(set_last_download_dir(&dir, "/tmp/eostage-temp", false).is_err());
        assert!(set_last_download_dir(&dir, "/private/var/folders/xx/yy", false).is_err());
        assert!(set_last_download_dir(&dir, "relative/folder", false).is_err());
        assert!(set_last_download_dir(&dir, &regular_file.to_string_lossy(), false).is_err());
        #[cfg(unix)]
        {
            // Dot-segment alias resolving into /tmp must be rejected on production save
            let dot_alias_tmp = format!("{}/../../../../../tmp", real_target.to_string_lossy());
            assert!(set_last_download_dir(&dir, &dot_alias_tmp, false).is_err());
            // Symlink pointing into real /tmp must be rejected on production save
            let sym_to_real_tmp = sandbox.join("link_to_real_tmp");
            std::os::unix::fs::symlink("/tmp", &sym_to_real_tmp).unwrap();
            assert!(
                set_last_download_dir(&dir, &sym_to_real_tmp.to_string_lossy(), false).is_err()
            );
        }
        assert_eq!(get_last_download_dir(&dir), None);

        // Preserve sibling fields when saving a valid canonicalized directory (with `.` / `..`)
        set_active_resource_id(&dir, "science.sentinel-1.standard.v1", false).unwrap();
        let dot_path = format!("{}/../campaign_a", sub_dir.to_string_lossy());
        let saved =
            set_last_download_dir_with_roots(&dir, &dot_path, false, &fake_temp_roots, false)
                .expect("save canonicalized valid dir");
        assert_eq!(saved.as_deref(), Some(canon_target.as_str()));
        assert_eq!(
            get_last_download_dir_with_roots(&dir, &fake_temp_roots, false).as_deref(),
            Some(canon_target.as_str())
        );
        assert_eq!(
            get_active_resource_id(&dir).as_deref(),
            Some("science.sentinel-1.standard.v1")
        );

        // Regular file, dot-segment into temp root, and symlink into temp root rejected in sandbox
        assert!(set_last_download_dir_with_roots(
            &dir,
            &regular_file.to_string_lossy(),
            false,
            &fake_temp_roots,
            false,
        )
        .is_err());
        let dot_into_temp = format!("{}/../fake_tmp", sub_dir.to_string_lossy());
        assert!(set_last_download_dir_with_roots(
            &dir,
            &dot_into_temp,
            false,
            &fake_temp_roots,
            false,
        )
        .is_err());
        #[cfg(unix)]
        {
            let link_to_temp = sandbox.join("link_to_fake_tmp");
            std::os::unix::fs::symlink(&fake_temp, &link_to_temp).unwrap();
            assert!(set_last_download_dir_with_roots(
                &dir,
                &link_to_temp.to_string_lossy(),
                false,
                &fake_temp_roots,
                false,
            )
            .is_err());
            // Tampering persisted file with symlink-to-temp must return None on read
            let mut tampered = read_prefs_file(&prefs_path(&dir)).unwrap();
            tampered.last_download_dir = Some(link_to_temp.to_string_lossy().into_owned());
            write_prefs_file_atomic(&dir, &tampered).unwrap();
            assert_eq!(
                get_last_download_dir_with_roots(&dir, &fake_temp_roots, false),
                None
            );
            // Restore valid target for unmounted test below
            tampered.last_download_dir = Some(canon_target.clone());
            write_prefs_file_atomic(&dir, &tampered).unwrap();
        }

        // Deleted / unmounted folder returns None on read without wiping saved preference
        std::fs::remove_dir_all(&real_target).unwrap();
        assert_eq!(
            get_last_download_dir_with_roots(&dir, &fake_temp_roots, false),
            None
        );
        // Recreating the folder (simulating drive remount) restores the preference
        std::fs::create_dir_all(&real_target).unwrap();
        assert_eq!(
            get_last_download_dir_with_roots(&dir, &fake_temp_roots, false).as_deref(),
            Some(canon_target.as_str())
        );

        // Tampering persisted file with a regular file path must return None on read
        let mut file_prefs = read_prefs_file(&prefs_path(&dir)).unwrap();
        file_prefs.last_download_dir = Some(regular_file.to_string_lossy().into_owned());
        write_prefs_file_atomic(&dir, &file_prefs).unwrap();
        assert_eq!(
            get_last_download_dir_with_roots(&dir, &fake_temp_roots, false),
            None
        );

        // Empty string clears the saved dir
        let cleared = set_last_download_dir(&dir, "   ", false).expect("clear last download dir");
        assert_eq!(cleared, None);
        assert_eq!(get_last_download_dir(&dir), None);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn lexical_temp_check_strips_windows_verbatim_prefixes() {
        assert!(is_temporary_system_download_path(r"\\?\C:\Windows\Temp"));
        assert!(is_temporary_system_download_path(
            r"\\?\C:\Windows\Temp\nested"
        ));
        let verbatim_local_temp = [
            r"\\?\C:", "Users", "example", "AppData", "Local", "Temp", "sub",
        ]
        .join(r"\");
        assert!(is_temporary_system_download_path(&verbatim_local_temp));
        let unc_temp = [
            r"\\?\UNC", "server", "share", "AppData", "Local", "Temp", "sub",
        ]
        .join(r"\");
        assert!(is_temporary_system_download_path(&unc_temp));
        assert!(!is_temporary_system_download_path(r"\\?\D:\EOStage\Data"));
    }
}
